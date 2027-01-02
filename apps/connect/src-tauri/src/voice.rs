//! Voice messages: recorded here, played by the webview.
//!
//! A voice message is an ordinary file in an ordinary message: Opus in Ogg, which every
//! system can play. Only its name says that it is more than that, see [`is_voice_name`],
//! and only its content decides how it is shown. So an app that does not know voice
//! messages gets a sound file, and groups, forwarding, backups and moves need nothing new.
//! The reasons are in `docs/design.md`, section 6.

#[cfg(target_os = "ios")]
pub(crate) mod apple;
pub(crate) mod microphone;
mod ogg;
#[cfg(target_os = "android")]
pub(crate) mod phone;
mod recording;
mod take;

use std::{fs::File, io::Read, path::Path};

use serde::Serialize;

pub(crate) use recording::{News, Recording};
pub(crate) use take::{FRAME, Take};

/// Larger files are shown as files, so that one message cannot fill the memory.
const MAX_LEN: u64 = 32 * 1024 * 1024;

/// What is shown of a voice message before anybody listens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct VoiceDto {
    millis: u64,
    /// The loudness from the beginning to the end, from 0 to 31. Empty if the file does not
    /// say so.
    wave: Vec<u8>,
}

/// Whether a file is called as voice messages are: `voice-20261231-184507.ogg`. The same
/// rule is in `src/voice.ts` and in `Notices.kt`.
pub(crate) fn is_voice_name(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("voice-")
        .and_then(|rest| rest.strip_suffix(".ogg"))
    else {
        return false;
    };
    let is_number = |text: &str, len| text.len() == len && text.bytes().all(|b| b.is_ascii_digit());
    (rest.split_once('-')).is_some_and(|(day, time)| is_number(day, 8) && is_number(time, 6))
}

fn read(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut content = Vec::new();
    file.take(MAX_LEN + 1).read_to_end(&mut content).ok()?;
    (content.len() as u64 <= MAX_LEN).then_some(content)
}

/// Nothing if the content is no voice message. The name of a file proves nothing.
pub(crate) fn look(path: &Path) -> Option<VoiceDto> {
    let take::Look { millis, wave } = take::look(&read(path)?)?;
    Some(VoiceDto { millis, wave })
}

/// The sound for the webview: the file as it is, or `plain`, without any codec.
pub(crate) fn sound(path: &Path, plain: bool) -> Option<Vec<u8>> {
    let content = read(path)?;
    if plain {
        return take::decode(&content);
    }
    // Nothing else gets to the decoder of the webview.
    take::look(&content).map(|_| content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_name_of_a_voice_message_is_one() {
        assert!(is_voice_name("voice-20261231-184507.ogg"));
        for other in [
            "voice-20261231-184507.mp3",
            "voice-20261231.ogg",
            "voice-2026123a-184507.ogg",
            "voice-20261231-1845071.ogg",
            "my voice-20261231-184507.ogg",
            "voice-20261231-184507.ogg.exe",
            "voice-.ogg",
            "",
        ] {
            assert!(!is_voice_name(other), "{other}");
        }
    }

    #[test]
    fn only_the_content_decides_what_is_played() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice-20261231-184507.ogg");
        std::fs::write(&path, b"MZ and more").unwrap();
        assert!(look(&path).is_none());
        assert!(sound(&path, false).is_none() && sound(&path, true).is_none());
        assert!(look(&dir.path().join("missing")).is_none());

        let file = take::Take::new().unwrap().finish();
        std::fs::write(&path, &file).unwrap();
        assert_eq!(look(&path).unwrap().millis, 0);
        assert_eq!(sound(&path, false), Some(file));
        assert!(sound(&path, true).unwrap().starts_with(b"RIFF"));
    }
}
