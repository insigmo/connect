//! What only Android's own interfaces can do. The other half is `PhonePlugin.kt`
//! in `gen/android`.
//!
//! The interface cannot call the plugin: no capability allows it. Everything goes
//! through the commands of this crate.
//!
//! # The Android context
//!
//! iroh asks for a call of `install_android_jni_context`, so that it can read the
//! DNS servers of the system. It must not be called here: `tao`, the window
//! library of Tauri, has already given the same `ndk_context` the application's
//! context when the first activity was created, which is before [`crate::run`]
//! opens a profile. A second call would end the process.

use std::{path::Path, sync::Arc};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, Wry,
    ipc::Channel,
    plugin::{Builder, PluginHandle, TauriPlugin},
};
use zeroize::{Zeroize, Zeroizing};

use crate::{
    commands::notice::NoticeAccess,
    dto::{bytes_from_hex, hex},
    error::{Code, Failure},
    secrets::{SecretStorage, Unavailable},
};

const PACKAGE: &str = "dev.connect.messenger";

/// The phone, as far as this app uses it.
#[derive(Clone)]
pub(crate) struct Phone(Arc<PluginHandle<Wry>>);

/// Makes [`Phone`] available as a state of the app.
pub(crate) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("phone")
        .setup(|handle, api| {
            let plugin = api.register_android_plugin(PACKAGE, "PhonePlugin")?;
            handle.manage(Phone(Arc::new(plugin)));
            Ok(())
        })
        .build()
}

#[derive(Serialize)]
struct Copy<'a> {
    path: &'a str,
    uri: &'a str,
}

#[derive(Serialize)]
struct Text<'a> {
    text: &'a str,
}

#[derive(Serialize)]
struct Secret<'a> {
    name: &'a str,
    secret: Option<&'a str>,
}

#[derive(Deserialize)]
struct Loaded {
    secret: Option<String>,
}

/// A file that was copied into the app.
#[derive(Deserialize)]
pub(crate) struct CopiedIn {
    /// The name that the app which owns the file gave it. It may be empty.
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// What this phone can do with video.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoAbilities {
    /// Names of the formats that it both encodes and decodes, the best first.
    pub(crate) codecs: Vec<String>,
    /// The largest picture that camera and codecs manage: lines, and pictures per
    /// second.
    pub(crate) lines: u32,
    pub(crate) per_second: u32,
}

/// Whether the user lets the app record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MicrophoneAccess {
    /// Since before.
    Granted,
    /// Only now.
    Allowed,
    Refused,
}

/// The plugin answers with an empty object if there is nothing to say.
#[derive(Deserialize)]
struct Done {}

impl Phone {
    /// Copies what the user picked, which Android names by a `content://`
    /// address, to a new file at `path`. The permission for the address ends
    /// with the app, and a file may only be read once, so a copy is needed
    /// until the message is sent.
    pub(crate) async fn copy_in(&self, uri: &str, path: &Path) -> Result<CopiedIn, Code> {
        let path = path.to_str().ok_or(Failure::Internal)?;
        let copied = self.0.run_mobile_plugin_async("copyIn", Copy { path, uri });
        copied.await.map_err(|_| Code::FileUnavailable)
    }

    /// Copies the file at `path` to a document that the user has created.
    pub(crate) async fn copy_out(&self, path: &Path, uri: &str) -> Result<(), Code> {
        let path = path.to_str().ok_or(Failure::Internal)?;
        let copied = self
            .0
            .run_mobile_plugin_async("copyOut", Copy { path, uri });
        copied.await.map(|Done {}| ()).map_err(|_| Code::Storage)
    }

    /// Lets the user choose an app that gets `text`.
    pub(crate) async fn share(&self, text: &str) -> Result<(), Code> {
        self.tell("shareText", text).await
    }

    /// Opens an address that is known to be one of the web.
    pub(crate) async fn open_web_address(&self, url: &str) -> Result<(), Code> {
        self.tell("openWebAddress", url)
            .await
            .map_err(|_| Code::BadLink)
    }

    /// Gives the bars of the system and the call screen the colours of the
    /// interface.
    pub(crate) async fn set_theme(&self, theme: &str, look: &str, chat: bool) -> Result<(), Code> {
        #[derive(Serialize)]
        struct Colours<'a> {
            theme: &'a str,
            look: &'a str,
            chat: bool,
        }
        let done = self
            .0
            .run_mobile_plugin_async::<Option<Done>>("setTheme", Colours { theme, look, chat });
        done.await.map(drop).map_err(|_| Failure::Internal.into())
    }

    pub(crate) async fn notice_access(&self) -> Result<NoticeAccess, Code> {
        let access = self.0.run_mobile_plugin_async("noticeAccess", ());
        access.await.map_err(|_| Failure::Internal.into())
    }

    pub(crate) async fn ask_notice_access(&self, awake: bool) -> Result<(), Code> {
        self.tell("askNoticeAccess", if awake { "awake" } else { "allowed" })
            .await
    }

    /// What the chips of this phone can do. Blocks the thread for a moment.
    pub(crate) fn video_abilities(&self) -> Result<VideoAbilities, Code> {
        let abilities = self.0.run_mobile_plugin("videoAbilities", ());
        abilities.map_err(|_| Failure::Internal.into())
    }

    /// Lets the system ask the user if they have not decided yet. Blocks the thread until
    /// they have answered.
    pub(crate) fn ask_for_microphone(&self) -> Result<MicrophoneAccess, Code> {
        #[derive(Deserialize)]
        struct Answer {
            access: MicrophoneAccess,
        }
        let answer = self.0.run_mobile_plugin("askForMicrophone", ());
        let answer = answer.map(|Answer { access }| access);
        answer.map_err(|_| Failure::Internal.into())
    }

    /// Begins to bring sound for the recording `id`, see `voice/phone.rs`.
    pub(crate) fn record_voice(&self, id: i64) -> Result<(), Code> {
        #[derive(Serialize)]
        struct Voice {
            id: i64,
        }
        let begun = (self.0).run_mobile_plugin::<Option<Done>>("recordVoice", Voice { id });
        begun.map(drop).map_err(|_| Failure::Internal.into())
    }

    async fn tell(&self, command: &str, text: &str) -> Result<(), Code> {
        // An answer without content is `null`.
        let done = self
            .0
            .run_mobile_plugin_async::<Option<Done>>(command, Text { text });
        done.await.map(drop).map_err(|_| Failure::Internal.into())
    }

    /// Calls `changed` whenever the phone has another network or other
    /// addresses, and once soon after the start.
    pub(crate) async fn watch_network(
        &self,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), Code> {
        #[derive(Serialize)]
        struct Watch {
            channel: Channel,
        }
        let channel = Channel::new(move |_| {
            changed();
            Ok(())
        });
        let watching = self
            .0
            .run_mobile_plugin_async::<Option<Done>>("watchNetwork", Watch { channel });
        watching
            .await
            .map(drop)
            .map_err(|_| Failure::Internal.into())
    }
}

/// The secrets are in files that a key of the Android Keystore encrypts. On the
/// way between the two halves of the app they are text, copies of which stay in
/// the memory of the process for a while; the interface never sees them.
impl SecretStorage for Phone {
    fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable> {
        let request = Secret { name, secret: None };
        let loaded = self.0.run_mobile_plugin::<Loaded>("loadSecret", request);
        let Some(mut text) = loaded.map_err(|error| report(&error))?.secret else {
            return Ok(None);
        };
        let secret = bytes_from_hex(&text).map(Zeroizing::new);
        text.zeroize();
        secret.map(Some).ok_or(Unavailable)
    }

    fn save(&self, name: &str, secret: &[u8]) -> Result<(), Unavailable> {
        let text = Zeroizing::new(hex(secret));
        let secret = Some(text.as_str());
        let saved = self
            .0
            .run_mobile_plugin::<Done>("saveSecret", Secret { name, secret });
        saved.map(|Done {}| ()).map_err(|error| report(&error))
    }
}

fn report(error: &tauri::plugin::mobile::PluginInvokeError) -> Unavailable {
    // The plugin names only the kind of its failure.
    eprintln!("the key storage failed: {error}");
    Unavailable
}

/// A setting for tests, by the name that the environment has on a computer. An
/// app on a phone gets no environment, so a development build reads the file
/// `test-settings` in its private folder, which `adb shell run-as` can write.
/// That command refuses release builds, and those do not look for the file.
#[cfg(debug_assertions)]
pub(crate) fn test_setting(handle: &AppHandle, name: &str) -> Option<String> {
    let file = handle.path().app_local_data_dir().ok()?;
    let text = std::fs::read_to_string(file.join("test-settings")).ok()?;
    crate::options::test_setting(&text, name)
}

/// A release has no test settings.
#[cfg(not(debug_assertions))]
pub(crate) fn test_setting(_handle: &AppHandle, _name: &str) -> Option<String> {
    None
}
