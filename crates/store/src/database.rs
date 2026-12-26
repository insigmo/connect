//! Creating and opening the encrypted database.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use connect_core::{group_state::GroupState, identity::ProfileId};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use rusqlite::{config::DbConfig, params};
use zeroize::Zeroizing;

use crate::{GroupLimits, StoreError, schema};

pub(crate) const OWNER: &str = "owner";

/// The name under which `SQLCipher` knows AWS-LC.
const CIPHER_PROVIDER: &str = "aws-lc";

/// The key that encrypts the database.
///
/// It is used without any strengthening, so it has to be random, never a
/// password. It is wiped from memory when dropped and does not appear in
/// `Debug` output.
pub struct DatabaseKey(Zeroizing<[u8; 32]>);

impl DatabaseKey {
    /// Picks a random key for a new database.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Random`] if the system cannot supply random bytes.
    pub fn generate() -> Result<Self, StoreError> {
        let mut key = Zeroizing::new([0; 32]);
        getrandom::fill(key.as_mut_slice()).map_err(StoreError::Random)?;
        Ok(Self(key))
    }

    /// Wraps a key from the system's key storage. The caller's copy is not
    /// wiped.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(Zeroizing::new(*bytes))
    }

    /// The key itself, for the system's key storage.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// A value that depends on the key and does not reveal it.
    fn check_value(&self) -> [u8; 32] {
        blake3::derive_key("connect-store database key check v1", self.0.as_slice())
    }
}

impl fmt::Debug for DatabaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DatabaseKey(..)")
    }
}

/// The open database of one profile.
///
/// While it is open, nothing else can open the same database. Every change is
/// on disk when its method returns.
pub struct Store {
    pub(crate) conn: Connection,
    pub(crate) owner: ProfileId,
    /// The states of groups that have been worked out, by the number of the row. Dropped
    /// with every change.
    pub(crate) group_states: RefCell<HashMap<i64, Arc<GroupState>>>,
    pub(crate) group_limits: GroupLimits,
}

impl Store {
    /// Makes a new database for the profile `owner` and opens it.
    ///
    /// The database appears under its name only when complete, so an
    /// interrupted call can be repeated.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::AlreadyExists`] if the database, or a write-ahead
    /// log that lost its database, is there. Returns other errors if the files
    /// cannot be written.
    pub fn create(path: &Path, key: &DatabaseKey, owner: ProfileId) -> Result<Self, StoreError> {
        Self::create_with(path, key, owner, schema::migrate)
    }

    /// Like [`create`](Self::create), with tables and content that `fill` makes.
    pub(crate) fn create_with<E: From<StoreError>>(
        path: &Path,
        key: &DatabaseKey,
        owner: ProfileId,
        fill: impl FnOnce(&mut Connection) -> Result<(), E>,
    ) -> Result<Self, E> {
        let unfinished = with_suffix(path, ".new");
        let mut conn = begin(path, &unfinished, key)?;
        fill(&mut conn)?;
        finish(conn, path, &unfinished, key, owner)?;
        Ok(Self::open(path, key, owner)?)
    }

    /// Opens the existing database of the profile `owner` and brings it to the
    /// newest version.
    ///
    /// Damage deeper in the file may show up only when that part is read, as
    /// [`StoreError::Damaged`]. [`check_integrity`](Self::check_integrity)
    /// reads everything.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`], [`StoreError::InUse`],
    /// [`StoreError::WrongKey`], [`StoreError::Damaged`],
    /// [`StoreError::WrongKeyOrDamaged`], [`StoreError::NewerVersion`] or
    /// [`StoreError::WrongOwner`] without having changed the database, and
    /// other errors if the files cannot be accessed.
    pub fn open(path: &Path, key: &DatabaseKey, owner: ProfileId) -> Result<Self, StoreError> {
        if !path.try_exists()? {
            return Err(StoreError::NotFound);
        }
        let key_check = read_key_check(path)?;
        let key_is_right = key_check.map(|value| value == key.check_value());

        let mut conn = connect(path, key, OpenFlags::empty())?;
        // Until the database is accepted, closing it must not move a write-ahead
        // log into it. Without a log, a normal close leaves no empty one behind.
        let log_exists = with_suffix(path, "-wal").try_exists()?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, log_exists)?;
        configure(&conn)
            .and_then(|()| schema::check_version(&conn))
            .map_err(|error| match (error, key_is_right) {
                (StoreError::Damaged, Some(false)) => StoreError::WrongKey,
                (StoreError::Damaged, None) => StoreError::WrongKeyOrDamaged,
                (error, _) => error,
            })?;
        if meta(&conn, OWNER)?.ok_or(StoreError::Damaged)? != owner.as_bytes() {
            return Err(StoreError::WrongOwner);
        }
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;

        // Every commit then costs one flush, and it is not lost in a power cut.
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if mode != "wal" {
            return Err(io::Error::other("the write-ahead log is not available").into());
        }
        schema::migrate(&mut conn)?;
        if key_is_right != Some(true) {
            fs::write(key_check_path(path), key.check_value())?;
        }
        Ok(Self {
            conn,
            owner,
            group_states: RefCell::default(),
            group_limits: GroupLimits::default(),
        })
    }

    /// The profile whose database this is.
    #[must_use]
    pub fn owner(&self) -> ProfileId {
        self.owner
    }

    /// Reads the whole database and checks that nothing in it was changed from
    /// outside. This takes time in proportion to its size.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Damaged`] if something is wrong.
    pub fn check_integrity(&self) -> Result<(), StoreError> {
        let mut statement = self.conn.prepare("PRAGMA cipher_integrity_check")?;
        if statement.exists([])? {
            return Err(StoreError::Damaged);
        }
        let result: String = self
            .conn
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if result == "ok" {
            Ok(())
        } else {
            Err(StoreError::Damaged)
        }
    }

    pub(crate) fn transaction(&mut self) -> Result<Transaction<'_>, StoreError> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

/// Makes an empty database at `unfinished`, which gets the name `path` later.
fn begin(path: &Path, unfinished: &Path, key: &DatabaseKey) -> Result<Connection, StoreError> {
    if path.try_exists()? || with_suffix(path, "-wal").try_exists()? {
        return Err(StoreError::AlreadyExists);
    }
    // Leftovers of an interrupted attempt. They were never in use.
    remove_if_exists(&with_suffix(unfinished, "-journal"))?;
    remove_if_exists(unfinished)?;
    let conn = connect(unfinished, key, OpenFlags::SQLITE_OPEN_CREATE)?;
    configure(&conn)?;
    Ok(conn)
}

fn finish(
    conn: Connection,
    path: &Path,
    unfinished: &Path,
    key: &DatabaseKey,
    owner: ProfileId,
) -> Result<(), StoreError> {
    set_meta(&conn, OWNER, owner.as_bytes())?;
    conn.close().map_err(|(_, error)| error)?;
    fs::write(key_check_path(path), key.check_value())?;
    fs::rename(unfinished, path)?;
    Ok(sync_parent(path)?)
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

/// Connects without reading the file, so a wrong key is not noticed yet.
/// Call [`configure`] next.
pub(crate) fn connect(
    path: &Path,
    key: &DatabaseKey,
    extra_flags: OpenFlags,
) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | extra_flags;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(1))?;

    // Its messages would go to the system log; callers get typed errors.
    conn.execute_batch("PRAGMA cipher_log_level = NONE")?;
    // An error of this statement could quote the key, so it is not passed on.
    conn.execute_batch(&key_statement(key))
        .map_err(|_| StoreError::EncryptionUnavailable)?;
    // Plain SQLite ignores the key without any error and does not know this
    // setting. Nothing has been written yet.
    let provider = conn.query_row("PRAGMA cipher_provider", [], |row| row.get::<_, String>(0));
    if provider.is_ok_and(|name| name == CIPHER_PROVIDER) {
        Ok(conn)
    } else {
        Err(StoreError::EncryptionUnavailable)
    }
}

/// Settings that last as long as the connection.
pub(crate) fn configure(conn: &Connection) -> Result<(), StoreError> {
    // The exclusive lock keeps a second process from sending the same queue.
    // `fullfsync` matters only on Apple systems, where a plain flush may stay
    // in the drive's cache.
    conn.execute_batch(
        "PRAGMA cipher_compatibility = 4;
         PRAGMA locking_mode = EXCLUSIVE;
         PRAGMA synchronous = FULL;
         PRAGMA fullfsync = ON;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA trusted_schema = OFF;",
    )?;
    Ok(())
}

fn key_statement(key: &DatabaseKey) -> Zeroizing<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    // The full size from the start, so that growing leaves no copies behind.
    let mut statement = Zeroizing::new(String::with_capacity(96));
    statement.push_str("PRAGMA key = \"x'");
    for byte in key.0.iter() {
        statement.push(char::from(HEX[usize::from(byte >> 4)]));
        statement.push(char::from(HEX[usize::from(byte & 15)]));
    }
    statement.push_str("'\"");
    statement
}

pub(crate) fn meta(conn: &Connection, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .optional()?)
}

pub(crate) fn set_meta(conn: &Connection, name: &str, value: &[u8]) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO meta (name, value) VALUES (?1, ?2)
         ON CONFLICT DO UPDATE SET value = excluded.value",
        params![name, value],
    )?;
    Ok(())
}

/// Times beyond what the database can hold, about 292 billion years, are cut.
pub(crate) fn time_to_db(seconds: u64) -> i64 {
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

pub(crate) fn time_from_db(seconds: i64) -> Result<u64, StoreError> {
    u64::try_from(seconds).map_err(|_| StoreError::Damaged)
}

pub(crate) fn array_from_db<const N: usize>(bytes: &[u8]) -> Result<[u8; N], StoreError> {
    bytes.try_into().map_err(|_| StoreError::Damaged)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

fn key_check_path(path: &Path) -> PathBuf {
    with_suffix(path, ".key-check")
}

/// Nothing if the file is missing or has the wrong size.
fn read_key_check(path: &Path) -> Result<Option<[u8; 32]>, StoreError> {
    match fs::read(key_check_path(path)) {
        Ok(bytes) => Ok(bytes.try_into().ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Makes a rename survive a power cut. Windows offers no such flush in the
/// standard library; there the new database may be gone after a power cut.
fn sync_parent(path: &Path) -> io::Result<()> {
    if cfg!(unix) {
        let parent = match path.parent() {
            Some(parent) if parent != Path::new("") => parent,
            _ => Path::new("."),
        };
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}
