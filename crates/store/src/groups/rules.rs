//! What the administrators ask of everyone in a group.
//!
//! Every device applies the rules itself: a changed application may ignore them,
//! and what it sends against them is not shown by the others. Nothing is thrown
//! away, so a rule that is taken back shows everything again.

use connect_core::{
    group_log::EntryHash,
    group_state::{GroupDenied, GroupState, Role},
    identity::ProfileId,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    content::{GroupAction, GroupContent},
    log::{GroupRow, GroupSigner, profile_from_db},
    messages::Placed,
};
use crate::{InvalidContent, Store, StoreError, database::time_to_db};

/// Longest pause that can be asked for between two messages of a member.
pub const MAX_SLOW_SECONDS: u32 = 24 * 60 * 60;
/// Most words in the filter.
pub const MAX_RULE_WORDS: usize = 100;
/// Longest word or phrase in the filter, in bytes.
pub const MAX_RULE_WORD_LEN: usize = 100;
/// Longest greeting, in bytes.
pub const MAX_WELCOME_LEN: usize = 2000;
/// Most people who can be kept out.
pub const MAX_BANNED: usize = 256;

/// Most channels of a group.
pub const MAX_CHANNELS: usize = 20;
/// Longest name of a channel, in bytes.
pub const MAX_CHANNEL_LEN: usize = 64;

pub(super) fn is_channel_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_CHANNEL_LEN && !name.contains(char::is_control)
}

/// The rules of a group. Zero and nothing mean that there is no such rule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRules {
    /// The least time between two messages of a member, in seconds.
    pub slow_seconds: u32,
    /// The largest file of a member, in bytes.
    pub max_file_bytes: u64,
    /// Messages with one of these in them are not shown.
    pub words: Vec<String>,
    /// What a new member reads first.
    pub welcome: String,
    /// Who is not to be let in again.
    pub banned: Vec<ProfileId>,
    /// Channels that messages can be sorted into. This field came later than the
    /// ones above, and has to stay behind them.
    pub channels: Vec<String>,
}

/// The rules as the first version wrote them.
#[derive(Deserialize)]
struct FirstRules {
    slow_seconds: u32,
    max_file_bytes: u64,
    words: Vec<String>,
    welcome: String,
    banned: Vec<ProfileId>,
}

/// A message as far as the rules look at it.
#[derive(Clone, Copy)]
pub(super) struct Written<'a> {
    pub author: &'a ProfileId,
    pub content: &'a GroupContent,
    pub sent_at: u64,
    /// Where it is stored, which for one author is the order in which they
    /// wrote: among those of the same second it tells which came first.
    pub row: i64,
}

/// Why a message of a member is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Withheld {
    /// It came too soon after the one before.
    TooSoon,
    /// It has a file that is too large.
    FileTooLarge,
    /// It has a word of the filter.
    Word,
}

impl GroupRules {
    pub(super) fn validate(&self) -> Result<(), InvalidContent> {
        let words_fit = self.words.len() <= MAX_RULE_WORDS
            && self
                .words
                .iter()
                .all(|word| !word.is_empty() && word.len() <= MAX_RULE_WORD_LEN);
        let fits = words_fit
            && self.slow_seconds <= MAX_SLOW_SECONDS
            && self.welcome.len() <= MAX_WELCOME_LEN
            && self.banned.len() <= MAX_BANNED
            && self.channels.len() <= MAX_CHANNELS
            && self.channels.iter().enumerate().all(|(index, name)| {
                is_channel_name(name) && !self.channels[..index].contains(name)
            });
        if fits {
            Ok(())
        } else {
            Err(InvalidContent::TextTooLong)
        }
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("plain data always encodes")
    }

    /// Fields that a later version adds are passed over, and those that an earlier
    /// one did not write are empty.
    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let (first, later) = postcard::take_from_bytes::<FirstRules>(bytes).ok()?;
        let channels = if later.is_empty() {
            Vec::new()
        } else {
            postcard::take_from_bytes::<Vec<String>>(later).ok()?.0
        };
        let rules = Self {
            slow_seconds: first.slow_seconds,
            max_file_bytes: first.max_file_bytes,
            words: first.words,
            welcome: first.welcome,
            banned: first.banned,
            channels,
        };
        rules.validate().is_ok().then_some(rules)
    }

    /// What of the content is against the words and the file size.
    fn against(&self, content: &GroupContent) -> Option<Withheld> {
        let too_large = self.max_file_bytes > 0
            && content
                .attachments
                .iter()
                .any(|file| file.size > self.max_file_bytes);
        if too_large {
            return Some(Withheld::FileTooLarge);
        }
        let text = content.text.to_lowercase();
        let has_word = |word: &String| text.contains(&word.to_lowercase());
        self.words.iter().any(has_word).then_some(Withheld::Word)
    }

    /// Whether the rules hold back a message. Administrators are not bound by
    /// them.
    pub(super) fn withholds(
        &self,
        conn: &Connection,
        group: i64,
        state: &GroupState,
        message: &Written<'_>,
    ) -> Result<Option<Withheld>, StoreError> {
        let Written {
            author,
            content,
            sent_at,
            row,
        } = *message;
        if state.role(author).is_some_and(|role| role >= Role::Admin) {
            return Ok(None);
        }
        if let Some(reason) = self.against(content) {
            return Ok(Some(reason));
        }
        if self.slow_seconds == 0 {
            return Ok(None);
        }
        let since = sent_at.saturating_sub(self.slow_seconds.into());
        let earlier: Option<i64> = conn
            .prepare_cached(
                "SELECT 1 FROM group_messages JOIN group_chains ON group_chains.id = chain
                 WHERE group_messages.group_number = ?1 AND author = ?2 AND void = 0
                   AND (sent_at < ?3 OR (sent_at = ?3 AND group_messages.id < ?5))
                   AND sent_at > ?4
                 LIMIT 1",
            )?
            .query_row(
                params![
                    group,
                    author.as_bytes(),
                    time_to_db(sent_at),
                    time_to_db(since),
                    row
                ],
                |row| row.get(0),
            )
            .optional()?;
        Ok(earlier.map(|_| Withheld::TooSoon))
    }
}

pub(super) fn put_rules(
    conn: &Connection,
    group: i64,
    placed: &Placed,
    rules: &[u8],
    revision: u32,
    sent_at: u64,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO group_rules
             (group_number, author, period, generation, sequence, rules, revision, sent_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT DO UPDATE SET
             period = excluded.period, generation = excluded.generation,
             sequence = excluded.sequence, rules = excluded.rules,
             revision = excluded.revision, sent_at = excluded.sent_at
         WHERE (excluded.period, excluded.generation, excluded.sequence)
             > (period, generation, sequence)",
    )?
    .execute(params![
        group,
        placed.chain.author.as_bytes(),
        placed.chain.period,
        time_to_db(placed.chain.generation),
        time_to_db(placed.sequence),
        rules,
        revision,
        time_to_db(sent_at)
    ])?;
    Ok(())
}

/// The newest rules of somebody who is an administrator now.
pub(super) fn effective(
    conn: &Connection,
    group: &GroupRow,
    state: &GroupState,
) -> Result<GroupRules, StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT author, rules FROM group_rules WHERE group_number = ?1
         ORDER BY revision DESC, sent_at DESC, author DESC",
    )?;
    let mut rows = statement.query([group.number])?;
    while let Some(row) = rows.next()? {
        let author = profile_from_db(row.get(0)?)?;
        // Checked here, so that it does not matter in which order things arrive.
        if state.role(&author).is_none_or(|role| role < Role::Admin) {
            continue;
        }
        let bytes: Vec<u8> = row.get(1)?;
        if let Some(rules) = GroupRules::decode(&bytes) {
            return Ok(rules);
        }
    }
    Ok(GroupRules::default())
}

impl Store {
    /// The rules of a group, empty if there are none.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_rules(
        &self,
        group: &connect_core::group_log::GroupId,
    ) -> Result<GroupRules, StoreError> {
        let group = self.known_group(group)?;
        let state = self.group_state(&group)?;
        effective(&self.conn, &group, &state)
    }

    /// Gives the group other rules, which only an administrator can do.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::GroupDenied`] for somebody else, invalid content, or
    /// the errors of [`send_group_message`](Self::send_group_message).
    pub fn set_group_rules(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &connect_core::group_log::GroupId,
        rules: &GroupRules,
        now: u64,
    ) -> Result<(), StoreError> {
        rules.validate().map_err(StoreError::from)?;
        let row = self.known_group(group)?;
        let state = self.group_state(&row)?;
        if state
            .role(&self.owner)
            .is_none_or(|role| role < Role::Admin)
        {
            return Err(GroupDenied::NotAllowed.into());
        }
        let rules = rules.encode();
        let change = |conn: &Connection, group: i64| {
            let last: u32 = conn.query_row(
                "SELECT coalesce(max(revision), 0) FROM group_rules WHERE group_number = ?1",
                [group],
                |row| row.get(0),
            )?;
            Ok(GroupAction::Rules {
                rules,
                revision: last.saturating_add(1),
            })
        };
        let none = |_: EntryHash| Ok::<_, StoreError>(());
        self.write_to_group(signer, group, now, false, change, none)?;
        Ok(())
    }
}
