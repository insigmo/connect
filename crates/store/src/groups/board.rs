//! The drawing board of a group: what members drew on it and what was taken off again.
//!
//! A stroke is an entry of the author's message chain, signed and passed on like a
//! message. Any member may take any stroke off. The board is what is drawn without what
//! is taken off, so it is the same for everybody, whatever arrived first. It is put
//! together when it is looked at.

use std::collections::HashSet;

use connect_core::{
    group_log::{ChainKind, EntryHash, GroupId},
    identity::ProfileId,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::{
    content::{GroupAction, GroupChange},
    log::{GroupSigner, chains},
    people::is_blocked,
};
use crate::{InvalidContent, Store, StoreError, database::time_to_db};

/// The size of the board, in its own units.
pub const BOARD_WIDTH: u16 = 1600;
/// See [`BOARD_WIDTH`].
pub const BOARD_HEIGHT: u16 = 1200;
/// How many colours a stroke can have. What they look like is up to the interface.
pub const BOARD_COLORS: u8 = 6;
/// The widest stroke.
pub const MAX_STROKE_WIDTH: u8 = 40;
/// The most points of one stroke.
pub const MAX_STROKE_POINTS: usize = 1000;
/// The most strokes that one entry takes off.
const MAX_ERASED: usize = 1000;

/// A line drawn in one go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stroke {
    /// Which of the [`BOARD_COLORS`].
    pub color: u8,
    /// In units of the board.
    pub width: u8,
    /// Where it goes. A single point is a dot.
    pub points: Vec<(u16, u16)>,
}

impl Stroke {
    pub(crate) fn is_valid(&self) -> bool {
        let is_on_board = |&(x, y): &(u16, u16)| x <= BOARD_WIDTH && y <= BOARD_HEIGHT;
        self.color < BOARD_COLORS
            && (1..=MAX_STROKE_WIDTH).contains(&self.width)
            && (1..=MAX_STROKE_POINTS).contains(&self.points.len())
            && self.points.iter().all(is_on_board)
    }
}

/// A stroke that is on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drawn {
    /// Names it, for taking it off.
    pub id: EntryHash,
    /// Who drew it.
    pub author: ProfileId,
    /// What they drew.
    pub stroke: Stroke,
}

impl Store {
    /// Draws a stroke on the board of a group.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotInGroup`], [`StoreError::InvalidContent`] or the errors of
    /// [`send_group_message`](Self::send_group_message).
    pub fn draw_in_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        stroke: Stroke,
        now: u64,
    ) -> Result<EntryHash, StoreError> {
        let draw = |_: &rusqlite::Connection, _| Ok(GroupAction::Draw(stroke));
        let (entry, _) =
            self.write_to_group(signer, group, now, false, draw, |_| Ok::<_, StoreError>(()))?;
        Ok(entry)
    }

    /// Takes strokes off the board, whoever drew them.
    ///
    /// # Errors
    ///
    /// As for [`draw_in_group`](Self::draw_in_group).
    pub fn erase_in_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        strokes: &[EntryHash],
        now: u64,
    ) -> Result<(), StoreError> {
        if strokes.is_empty() {
            return Err(InvalidContent::Empty.into());
        }
        for targets in strokes.chunks(MAX_ERASED) {
            let targets = targets.to_vec();
            let erase = |_: &rusqlite::Connection, _| Ok(GroupAction::Erase { targets });
            self.write_to_group(
                signer,
                group,
                now,
                false,
                erase,
                |_| Ok::<_, StoreError>(()),
            )?;
        }
        Ok(())
    }

    /// The strokes on the board, the lowest layer first. What blocked people did does
    /// not count.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_board(&self, group: &GroupId) -> Result<Vec<Drawn>, StoreError> {
        let group = self.known_group(group)?;
        let state = self.group_state(&group)?;
        let mut drawn = Vec::new();
        let mut erased = HashSet::new();
        let mut statement = self.conn.prepare_cached(
            "SELECT hash, payload FROM group_entries
             WHERE chain = ?1 AND sequence < ?2 AND payload IS NOT NULL",
        )?;
        for chain in chains(&self.conn, group.number)? {
            let author = chain.id.author;
            if chain.id.kind != ChainKind::Messages || is_blocked(&self.conn, &author)? {
                continue;
            }
            // What was written after a membership ended does not count, except for the
            // owner, who keeps what they did.
            let end = match state.end(&chain.id) {
                _ if author == self.owner => u64::MAX,
                end => end.unwrap_or(0),
            };
            let mut rows = statement.query(params![chain.number, time_to_db(end)])?;
            while let Some(row) = rows.next()? {
                let id = EntryHash::from_bytes(row.get(0)?);
                let payload: Vec<u8> = row.get(1)?;
                match GroupChange::decode(&payload).map(|c| (c.sent_at, c.action)) {
                    Some((sent_at, GroupAction::Draw(stroke))) => {
                        drawn.push((sent_at, Drawn { id, author, stroke }));
                    }
                    Some((_, GroupAction::Erase { targets })) => erased.extend(targets),
                    _ => {}
                }
            }
        }
        drawn.retain(|(_, drawn)| !erased.contains(&drawn.id));
        drawn.sort_by_key(|(sent_at, drawn)| (*sent_at, *drawn.id.as_bytes()));
        Ok(drawn.into_iter().map(|(_, drawn)| drawn).collect())
    }
}
