//! Copying the content of a database into another one, for a backup or for a move
//! to another device.
//!
//! The content is cut into pieces that do not depend on each other. Rows that are
//! written once and rarely change are grouped by their number, so that a new
//! message changes only the last piece and the others can be left where they are.
//!
//! A piece names the version of the tables. The new database is first made in that
//! version and then brought to the newest one, like any older database.

use std::path::Path;

use connect_core::identity::ProfileId;
use rusqlite::{
    Connection, ToSql, Transaction, params_from_iter,
    types::{Assign, ValueRef},
};
use serde::{Deserialize, Serialize};

use crate::{
    DatabaseKey, Store, StoreError, contacts::SUPERSEDING_RECORD, database::OWNER,
    moving::OUTGOING_MOVE, schema, search, settings,
};

/// Numbers of rows that belong into one piece.
const GROUP_LEN: i64 = 512;

struct Table {
    name: &'static str,
    order: &'static str,
    /// The column whose number decides about the piece. Without one the whole table
    /// is one piece.
    group: Option<&'static str>,
}

const fn table(name: &'static str, order: &'static str, group: Option<&'static str>) -> Table {
    Table { name, order, group }
}

/// What is copied, in an order in which every row finds the rows that it refers to.
///
/// The index of the search is made anew, and a call that is going on belongs to
/// this device.
const TABLES: &[Table] = &[
    table(META, "name", None),
    table("contacts", "id", None),
    table("messages", "id", Some("id")),
    table("attachments", "message, number", Some("message")),
    table("reactions", "message, outgoing", Some("message")),
    table("outbox", "number", Some("number")),
    table("groups", "id", None),
    table("group_chains", "id", None),
    table("group_entries", "id", Some("id")),
    table("group_messages", "id", Some("id")),
    table("group_attachments", "message, number", Some("message")),
    table("group_edits", "group_number, target, author", None),
    table("group_reactions", "group_number, target, author", None),
    table("group_pins", "group_number, author", None),
    table("group_rules", "group_number, author", None),
    table("group_receipts", "chain, member", None),
    table("group_people", "profile", None),
    table("followed_invites", "issuer", None),
];
const META: &str = "meta";

#[derive(Serialize, Deserialize)]
struct Piece {
    version: i64,
    table: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

#[derive(Serialize, Deserialize)]
enum Cell {
    Null,
    Integer(i64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    fn read(value: ValueRef<'_>) -> Result<Self, StoreError> {
        Ok(match value {
            ValueRef::Null => Self::Null,
            ValueRef::Integer(number) => Self::Integer(number),
            ValueRef::Text(text) => {
                let text = std::str::from_utf8(text).map_err(|_| StoreError::Damaged)?;
                Self::Text(text.to_owned())
            }
            ValueRef::Blob(bytes) => Self::Blob(bytes.to_vec()),
            // No table has such a column.
            ValueRef::Real(_) => return Err(StoreError::Damaged),
        })
    }
}

impl ToSql for Cell {
    fn to_sql(&self, target: Assign) -> rusqlite::Result<()> {
        match self {
            Self::Null => ValueRef::Null,
            Self::Integer(number) => ValueRef::Integer(*number),
            Self::Text(text) => ValueRef::Text(text.as_bytes()),
            Self::Blob(bytes) => ValueRef::Blob(bytes),
        }
        .to_sql(target)
    }
}

impl Store {
    /// Passes the content of the database to `take`, piece by piece: contacts,
    /// conversations, the delivery queue, invites, requests, groups and
    /// settings. The same content always gives the same pieces.
    ///
    /// Left out is what belongs to this device: the record that
    /// [supersedes](Self::superseding_record) it, its [move](Self::outgoing_move) to
    /// another device, the call that is going on, and the settings named in
    /// `without_settings`.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn export(
        &self,
        without_settings: &[&str],
        mut take: impl FnMut(Vec<u8>),
    ) -> Result<(), StoreError> {
        let version = schema::version(&self.conn)?;
        let own = [OWNER, SUPERSEDING_RECORD, OUTGOING_MOVE];
        let mut left_out: Vec<_> = own.map(str::to_owned).to_vec();
        let settings = without_settings.iter();
        left_out.extend(settings.map(|name| format!("{}{name}", settings::PREFIX)));

        for table in TABLES {
            let columns = columns(&self.conn, table.name)?;
            let new_piece = |rows| Piece {
                version,
                table: table.name.to_owned(),
                columns: columns.clone(),
                rows,
            };
            let mut rows = Vec::new();
            let mut current_group = None;
            let mut statement = self.conn.prepare(&format!(
                "SELECT {}, {} FROM {} ORDER BY {}",
                table.group.unwrap_or("0"),
                columns.join(", "),
                table.name,
                table.order
            ))?;
            let mut found = statement.query([])?;
            while let Some(row) = found.next()? {
                let group = row.get::<_, i64>(0)? / GROUP_LEN;
                if current_group
                    .replace(group)
                    .is_some_and(|last| last != group)
                {
                    take(encode(&new_piece(std::mem::take(&mut rows))));
                }
                let cells = (1..=columns.len()).map(|index| Cell::read(row.get_ref(index)?));
                let cells: Vec<_> = cells.collect::<Result<_, _>>()?;
                let is_left_out = table.name == META
                    && matches!(&cells[0], Cell::Text(name) if left_out.contains(name));
                if !is_left_out {
                    rows.push(cells);
                }
            }
            // Without this one a database that is almost empty would have no piece.
            if table.name == META || !rows.is_empty() {
                take(encode(&new_piece(rows)));
            }
        }
        Ok(())
    }

    /// Makes a new database like [`create`](Self::create) and fills it with the
    /// pieces of an [`export`](Self::export), in their order. It appears under its
    /// name only when complete.
    ///
    /// The pieces must come from a source that is trusted as much as this device:
    /// they are not checked beyond what the database itself demands.
    ///
    /// # Errors
    ///
    /// As for [`create`](Self::create), [`StoreError::NewerVersion`] if a newer
    /// version of the application made the pieces, [`StoreError::Damaged`] if they
    /// are none, and the first error among `pieces`.
    pub fn import<E: From<StoreError>>(
        path: &Path,
        key: &DatabaseKey,
        owner: ProfileId,
        pieces: impl IntoIterator<Item = Result<Vec<u8>, E>>,
    ) -> Result<Self, E> {
        let database = |error: rusqlite::Error| E::from(error.into());
        Self::create_with(path, key, owner, |conn| {
            let mut pieces = pieces.into_iter();
            let mut next = pieces.next().transpose()?.as_deref().map(decode);
            let first = next.take().ok_or(StoreError::Damaged)??;
            let version = first.version;
            schema::create_version(conn, version)?;

            let tx = conn.transaction().map_err(database)?;
            insert(&tx, &first)?;
            for piece in pieces {
                let piece = decode(&piece?)?;
                if piece.version != version {
                    return Err(StoreError::Damaged.into());
                }
                insert(&tx, &piece)?;
            }
            // Later versions keep the index as it is.
            if tx.table_exists(None, "message_search").map_err(database)? {
                search::index_all(&tx)?;
            }
            tx.commit().map_err(database)?;
            Ok(schema::migrate(conn)?)
        })
    }
}

fn encode(piece: &Piece) -> Vec<u8> {
    postcard::to_stdvec(piece).expect("serialising to memory cannot fail")
}

fn decode(bytes: &[u8]) -> Result<Piece, StoreError> {
    match postcard::take_from_bytes(bytes) {
        Ok((piece, [])) => Ok(piece),
        _ => Err(StoreError::Damaged),
    }
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>, StoreError> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    let names = statement.query_map([table], |row| row.get(0))?;
    Ok(names.collect::<Result<_, _>>()?)
}

fn insert(tx: &Transaction<'_>, piece: &Piece) -> Result<(), StoreError> {
    let table = TABLES.iter().find(|table| table.name == piece.table);
    let name = table.ok_or(StoreError::Damaged)?.name;
    // The names are part of a statement, so they have to be the known ones.
    if columns(tx, name)? != piece.columns {
        return Err(StoreError::Damaged);
    }
    let places = vec!["?"; piece.columns.len()].join(", ");
    let columns = piece.columns.join(", ");
    let mut statement =
        tx.prepare_cached(&format!("INSERT INTO {name} ({columns}) VALUES ({places})"))?;
    for row in &piece.rows {
        statement.execute(params_from_iter(row))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use connect_core::identity::{DeviceRecord, NodeId, ProfileKey};

    use super::*;

    /// Backups last longer than versions of the app.
    #[test]
    fn rows_of_an_old_version_are_brought_to_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let profile = |seed| ProfileKey::from_secret_bytes(&[seed; 32]);
        let (owner, contact) = (profile(1).public(), profile(2).public());
        let node = NodeId::from_bytes(*contact.as_bytes()).unwrap();
        let record = DeviceRecord::issue(&profile(2), node, 1, 7).encode();
        let piece = |table: &str, columns: &str, row: Vec<Cell>| {
            Ok::<_, StoreError>(encode(&Piece {
                version: 1,
                table: table.into(),
                columns: columns.split(' ').map(Into::into).collect(),
                rows: vec![row],
            }))
        };
        let number = Cell::Integer;
        let contacts =
            "id profile name state device_record added_at failed_attempts next_attempt_at";
        let messages = "id contact outgoing message_id position text reply_outgoing reply_id sent_at stored_at revision deleted status";
        let pieces = [
            piece(
                "contacts",
                contacts,
                vec![
                    number(1),
                    Cell::Blob(contact.as_bytes().to_vec()),
                    Cell::Text("Bob".into()),
                    number(1),
                    Cell::Blob(record),
                    number(7),
                    number(0),
                    number(0),
                ],
            ),
            piece(
                "messages",
                messages,
                vec![
                    number(1),
                    number(1),
                    number(0),
                    Cell::Blob(vec![1; 16]),
                    number(1),
                    Cell::Text("Старое сообщение".into()),
                    Cell::Null,
                    Cell::Null,
                    number(5),
                    number(5),
                    number(0),
                    number(0),
                    number(1),
                ],
            ),
        ];
        let key = DatabaseKey::from_bytes(&[5; 32]);
        let store = Store::import(&dir.path().join("db"), &key, owner, pieces).unwrap();
        assert_eq!(store.contacts().unwrap()[0].name, "Bob");
        assert_eq!(store.search("старое", None, None, 10).unwrap().len(), 1);
        assert!(store.calls(None, 10).unwrap().is_empty());
        store.check_integrity().unwrap();
    }

    /// A new table must not be forgotten.
    #[test]
    fn every_table_is_copied_or_left_out_on_purpose() {
        let dir = tempfile::tempdir().unwrap();
        let owner = ProfileKey::from_secret_bytes(&[1; 32]).public();
        let key = DatabaseKey::from_bytes(&[5; 32]);
        let store = Store::create(&dir.path().join("db"), &key, owner).unwrap();
        let mut statement = store
            .conn
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")
            .unwrap();
        let names = statement.query_map([], |row| row.get(0)).unwrap();
        for name in names.map(|name| -> String { name.unwrap() }) {
            let is_left_out = name == "open_call"
                || name.starts_with("message_search")
                || name.starts_with("sqlite_");
            let is_copied = TABLES.iter().any(|table| table.name == name);
            assert!(is_copied != is_left_out, "{name}");
        }
    }
}
