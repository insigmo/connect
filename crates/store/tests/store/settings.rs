//! Values of the application.

use connect_store::Store;
use tempfile::tempdir;

use super::{database_key, profile};

#[test]
fn a_setting_is_replaced_and_kept() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut store = Store::create(&path, &database_key(), profile(1)).unwrap();
    assert_eq!(store.setting("name").unwrap(), None);
    store.set_setting("name", b"first").unwrap();
    store.set_setting("name", b"second").unwrap();
    // The crate keeps the owner's profile under this name.
    store.set_setting("owner", b"not a profile").unwrap();
    drop(store);

    let store = Store::open(&path, &database_key(), profile(1)).unwrap();
    assert_eq!(store.setting("name").unwrap().unwrap(), b"second");
    assert_eq!(store.owner(), profile(1));
}
