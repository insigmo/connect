//! Full-text search in messages and file names.

use connect_core::identity::ProfileId;
use rusqlite::{Connection, Transaction, params};
use unicode_normalization::UnicodeNormalization;

use crate::{
    Message, Position, Store, StoreError, contacts::find_contact, database::time_to_db,
    messages::page_len,
};

/// Bounds of the time when a message was stored here, in Unix seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Period {
    /// The first second of it.
    pub since: Option<u64>,
    /// The first second that is not part of it.
    pub until: Option<u64>,
}

/// Words beyond this number are ignored.
const MAX_QUERY_WORDS: usize = 32;

impl Store {
    /// Messages that contain every word of `query`, newest first. Searches the
    /// text and the names of attached files, in one conversation or in all of
    /// them.
    ///
    /// Letter case does not matter, nor does the difference between `е` and
    /// `ё`. A word also finds longer words that begin with it, but no other
    /// forms: `кошк` finds `кошка`, `кошку` does not. A query without letters
    /// and digits finds nothing.
    ///
    /// Returns at most `limit` messages, and never more than
    /// [`MAX_PAGE_LEN`](crate::MAX_PAGE_LEN). To continue, pass the position
    /// of the last one as `before`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn search(
        &self,
        query: &str,
        contact: Option<&ProfileId>,
        before: Option<Position>,
        limit: usize,
    ) -> Result<Vec<Message>, StoreError> {
        self.search_within(query, contact, Period::default(), before, limit)
    }

    /// As [`Store::search`], among the messages of `period`. A period with an
    /// empty query gives every message of it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn search_within(
        &self,
        query: &str,
        contact: Option<&ProfileId>,
        period: Period,
        before: Option<Position>,
        limit: usize,
    ) -> Result<Vec<Message>, StoreError> {
        let contact_id = match contact {
            Some(profile) => {
                let found = find_contact(&self.conn, profile)?;
                Some(found.ok_or(StoreError::UnknownContact)?.0)
            }
            None => None,
        };
        let expression = match_expression(query);
        let everything = query.trim().is_empty() && period != Period::default();
        if expression.is_none() && !everything {
            return Ok(Vec::new());
        }
        let matching = if expression.is_some() {
            "messages.id IN (SELECT rowid FROM message_search WHERE message_search MATCH ?1)"
        } else {
            "?1 IS NULL AND messages.deleted = 0 AND messages.call IS NULL"
        };
        self.load_messages(
            &format!(
                "WHERE {matching}
                   AND (?2 IS NULL OR messages.contact = ?2) AND messages.position < ?3
                   AND messages.stored_at >= ?5 AND messages.stored_at < ?6
                 ORDER BY messages.position DESC LIMIT ?4"
            ),
            params![
                expression,
                contact_id,
                before.map_or(i64::MAX, |position| position.0),
                page_len(limit),
                period.since.map_or(0, time_to_db),
                period.until.map_or(i64::MAX, time_to_db)
            ],
        )
    }
}

/// Migration from version 1 to 2.
pub(crate) fn create_index(tx: &Transaction<'_>) -> Result<(), StoreError> {
    // Diacritics are left to `fold`, which knows which ones matter. With
    // `secure-delete` no words of deleted messages stay in the index.
    tx.execute_batch(
        "CREATE VIRTUAL TABLE message_search
             USING fts5(body, tokenize = 'unicode61 remove_diacritics 0');
         INSERT INTO message_search (message_search, rank) VALUES ('secure-delete', 1);
         CREATE TRIGGER message_search_delete AFTER DELETE ON messages BEGIN
             DELETE FROM message_search WHERE rowid = old.id;
         END;",
    )?;
    index_all(tx)
}

/// Fills the empty index.
pub(crate) fn index_all(tx: &Transaction<'_>) -> Result<(), StoreError> {
    let messages: Vec<i64> = tx
        .prepare("SELECT id FROM messages WHERE position IS NOT NULL AND deleted = 0")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for message in messages {
        index_message(tx, message)?;
    }
    Ok(())
}

/// Brings the index up to date with the stored text and file names.
pub(crate) fn index_message(conn: &Connection, message: i64) -> Result<(), StoreError> {
    let body: String = conn
        .prepare_cached(
            "SELECT text || coalesce((SELECT group_concat(char(10) || file_name, '')
                                      FROM attachments WHERE message = messages.id), '')
             FROM messages WHERE id = ?1",
        )?
        .query_row([message], |row| row.get(0))?;
    remove_message(conn, message)?;
    conn.prepare_cached("INSERT INTO message_search (rowid, body) VALUES (?1, ?2)")?
        .execute(params![message, fold(&body)])?;
    Ok(())
}

pub(crate) fn remove_message(conn: &Connection, message: i64) -> Result<(), StoreError> {
    conn.prepare_cached("DELETE FROM message_search WHERE rowid = ?1")?
        .execute([message])?;
    Ok(())
}

/// Text in the form in which it is compared. Letters typed as a base letter
/// and a mark, as in file names from a Mac, become one character.
fn fold(text: &str) -> String {
    text.nfc()
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ё' { 'е' } else { c })
        .collect()
}

/// Turns what the user typed into a query without any special characters.
fn match_expression(query: &str) -> Option<String> {
    let folded = fold(query);
    let words: Vec<String> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(MAX_QUERY_WORDS)
        .map(|word| format!("\"{word}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}
