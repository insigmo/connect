//! What the interface remembers about the conversations, and when a contact was last
//! connected. All of it is private, so it is in the encrypted database and not in the
//! storage of the webview.

use std::collections::{BTreeMap, HashMap};

use connect_core::identity::ProfileId;
use connect_messenger::Messenger;
use connect_store::{Store, StoreError};
use serde::{Deserialize, Serialize};

use super::App;
use crate::{
    dto::{Overview, now, parse_profile},
    error::{Code, Failure},
};

/// Names of the settings in the profile.
pub(super) const HIDE_TYPING: &str = "hide-typing";
const SHELF: &str = "shelf";
const SEEN: &str = "last-seen";

/// How the user has arranged the conversations. They are named as in
/// [`NoticeDto::talk`](super::notice::NoticeDto::talk).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ShelfDto {
    /// Above all others, in this order.
    pub(crate) pinned: Vec<String>,
    /// Conversations without notices.
    pub(crate) muted: Vec<String>,
    /// What was begun to write, by conversation.
    pub(crate) drafts: BTreeMap<String, String>,
    /// Emoji that were used last, the latest first.
    pub(crate) emoji: Vec<String>,
    /// Contacts whose safety number the user has compared.
    pub(crate) verified: Vec<String>,
    /// Lists of conversations that the user has put together.
    pub(crate) folders: Vec<FolderDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FolderDto {
    pub(crate) name: String,
    pub(crate) talks: Vec<String>,
}

/// When each contact was last connected, in Unix seconds, by profile.
pub(super) type LastSeen = HashMap<String, u64>;

fn read_setting<T: Default + for<'a> Deserialize<'a>>(
    store: &Store,
    name: &str,
) -> Result<T, StoreError> {
    let stored = store.setting(name)?;
    let parse = |stored: Vec<u8>| serde_json::from_slice(&stored).ok();
    Ok(stored.and_then(parse).unwrap_or_default())
}

pub(super) fn read_shelf(store: &Store) -> Result<ShelfDto, StoreError> {
    read_setting(store, SHELF)
}

impl App {
    pub(crate) async fn shelf(&self) -> Result<ShelfDto, Code> {
        Ok(self.messenger()?.read(read_shelf).await?)
    }

    pub(crate) async fn save_shelf(&self, arranged: &ShelfDto) -> Result<(), Code> {
        let value = serde_json::to_vec(arranged).map_err(|_| Failure::Internal)?;
        Ok(self.messenger()?.save_setting(SHELF, value).await?)
    }

    /// Tells a contact that the owner is writing to them.
    pub(crate) fn tell_typing(&self, contact: &str) -> Result<(), Code> {
        let (messenger, contact) = (self.messenger()?, parse_profile(contact)?);
        if !self.state().hides_typing {
            messenger.tell_typing(&contact);
        }
        Ok(())
    }

    /// Before anything of a profile is shown.
    pub(super) async fn recall_last_seen(&self, messenger: &Messenger) {
        // A failure of the storage is reported where it matters.
        let seen = messenger.read(|store| read_setting(store, SEEN)).await;
        self.state().last_seen = seen.unwrap_or_default();
    }

    /// Notes the time for contacts who are connected, or were a moment ago.
    pub(super) async fn saw(&self, messenger: &Messenger, contacts: &[ProfileId]) {
        if !contacts.is_empty() {
            let seen = contacts.iter().map(|contact| (contact.to_string(), now()));
            self.state().last_seen.extend(seen);
            self.save_last_seen(messenger).await;
        }
    }

    /// The app is about to close, and nobody will say that they are gone.
    pub(super) async fn saw_everyone(&self, messenger: &Messenger) {
        let contacts = messenger.read(Store::contacts).await.unwrap_or_default();
        let contacts = contacts.into_iter().map(|contact| contact.profile);
        let online: Vec<_> = contacts.filter(|id| messenger.is_online(id)).collect();
        self.saw(messenger, &online).await;
    }

    /// Forgets somebody whose conversation was deleted.
    pub(super) async fn forget_last_seen(&self, messenger: &Messenger, contact: &ProfileId) {
        self.state().last_seen.remove(&contact.to_string());
        self.save_last_seen(messenger).await;
    }

    async fn save_last_seen(&self, messenger: &Messenger) {
        let value = serde_json::to_vec(&self.state().last_seen);
        if let Ok(value) = value {
            // It fails for a profile that has moved away, which is as it should be.
            let _ = messenger.save_setting(SEEN, value).await;
        }
    }

    /// Adds what is not in the database: who is connected, and when others were.
    pub(super) fn complete_presence(
        &self,
        messenger: &Messenger,
        overview: &mut Overview,
    ) -> Result<(), Code> {
        for person in &mut overview.people {
            person.online = messenger.is_online(&parse_profile(&person.id)?);
        }
        let state = self.state();
        for person in &mut overview.people {
            // Whoever is blocked is never connected, which says nothing about them.
            let seen = state.last_seen.get(&person.id).copied();
            person.seen_at = seen.filter(|_| !person.blocked);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json, to_value};

    use super::*;

    #[test]
    fn a_shelf_has_the_shape_that_the_interface_expects() {
        let shelf = json!({
            "pinned": ["a"], "muted": ["group:b"], "drafts": { "a": "text" }, "emoji": ["+"],
            "verified": ["c"], "folders": [{ "name": "d", "talks": ["a"] }],
        });
        let read: ShelfDto = from_value(shelf.clone()).unwrap();
        assert_eq!(to_value(&read).unwrap(), shelf);
        // An older app has stored less, and a newer one more.
        let other = json!({ "muted": ["c"], "unknown": 1 });
        let read: ShelfDto = from_value(other).unwrap();
        assert!(read.muted == ["c"] && read.pinned.is_empty());
    }
}
