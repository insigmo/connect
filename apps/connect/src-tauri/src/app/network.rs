//! The servers that the user has chosen, and how the contacts are reached.

use connect_net::{PathKind, Relays};
use connect_store::Store;

use super::App;
use crate::{
    dto::{LinkDto, NetworkReportDto},
    error::Code,
    options::own_relays,
};

/// The setting with the relays of the user, one address on each line.
const OWN_RELAYS: &str = "own-relays";
/// The setting that switches the search in the local network on.
const LOCAL: &str = "local-discovery";
/// The setting that lets contacts who have moved be found, and the owner by them.
const MOVED: &str = "find-moved";

/// Whether the user wants to be found again after changing devices.
pub(super) fn finds_moved(store: &Store) -> bool {
    // Off unless it was switched on: strangers see the IP address.
    matches!(store.setting(MOVED), Ok(Some(value)) if value == [1])
}

/// Whether the user wants to be found in the local network.
pub(super) fn looks_locally(store: &Store) -> bool {
    // Off unless it was switched on: others in the network see the device.
    matches!(store.setting(LOCAL), Ok(Some(value)) if value == [1])
}

impl App {
    /// The relays of the settings, if they count and there are any.
    pub(super) fn chosen_relays(&self, store: &Store) -> Option<Relays> {
        if self.options.fixed_relays {
            return None;
        }
        // What cannot be read is as if nothing had been chosen.
        let text = String::from_utf8(store.setting(OWN_RELAYS).ok()??).ok()?;
        own_relays(&text).ok()?
    }

    pub(crate) async fn network_report(&self) -> Result<NetworkReportDto, Code> {
        let messenger = self.messenger()?;
        let own = messenger.read(|store| store.setting(OWN_RELAYS)).await?;
        let contacts = messenger.read(Store::contacts).await?;
        let local = messenger.read(|store| Ok(looks_locally(store))).await?;
        let moved = messenger.read(|store| Ok(finds_moved(store))).await?;
        let links = contacts.iter().filter_map(|contact| {
            let path = messenger.path(&contact.profile)?;
            let server = (path.kind == PathKind::Relay).then(|| path.remote().to_owned());
            Some(LinkDto {
                contact: contact.profile.to_string(),
                server,
                delay: u32::try_from(path.rtt.as_millis()).unwrap_or(u32::MAX),
            })
        });
        let links = links.collect();
        let (relays, public) = match &self.state().relays {
            Relays::Urls(urls) => (urls.iter().map(ToString::to_string).collect(), false),
            Relays::PublicForDevelopment => (Vec::new(), true),
            Relays::None => (Vec::new(), false),
        };
        Ok(NetworkReportDto {
            relays,
            public,
            fixed: self.options.fixed_relays,
            own: String::from_utf8_lossy(&own.unwrap_or_default()).into_owned(),
            links,
            local,
            moved,
        })
    }

    /// Takes effect when the messenger starts again.
    pub(crate) async fn set_local_discovery(&self, on: bool) -> Result<(), Code> {
        let messenger = self.messenger()?;
        Ok(messenger.save_setting(LOCAL, vec![u8::from(on)]).await?)
    }

    /// Takes effect when the messenger starts again.
    pub(crate) async fn set_find_moved(&self, on: bool) -> Result<(), Code> {
        let messenger = self.messenger()?;
        Ok(messenger.save_setting(MOVED, vec![u8::from(on)]).await?)
    }

    /// Takes effect when the messenger starts again.
    pub(crate) async fn set_relays(&self, text: &str) -> Result<(), Code> {
        own_relays(text).map_err(|_| Code::InvalidRelay)?;
        let messenger = self.messenger()?;
        let text = text.trim().as_bytes().to_vec();
        Ok(messenger.save_setting(OWN_RELAYS, text).await?)
    }
}
