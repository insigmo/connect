//! Messages that wait for their time. The app sends them while it runs: there is
//! no server that could do it instead.

use std::{sync::Arc, time::Duration};

use connect_messenger::{Draft, GroupDraft, Messenger};
use connect_store::{MAX_TEXT_LEN, Store};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use super::{App, groups::parse_group};
use crate::{
    dto::{now, parse_profile},
    error::{Code, Failure},
    files::random_name,
};

/// Name of the setting in the profile.
const SETTING: &str = "scheduled";
/// The clock may jump, and a phone may have slept.
const LOOK_AGAIN: Duration = Duration::from_secs(15);
/// More than anyone plans.
const MAX_SCHEDULED: usize = 100;

/// How often a message leaves again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Repeat {
    #[default]
    Never,
    Daily,
    Weekly,
}

impl Repeat {
    /// The next time after `now`, for a message that was due at `at`. What was
    /// missed while the app did not run is not sent again.
    fn next(self, at: u64, now: u64) -> Option<u64> {
        let period = match self {
            Self::Never => return None,
            Self::Daily => 24 * 60 * 60,
            Self::Weekly => 7 * 24 * 60 * 60,
        };
        let passed = now.saturating_sub(at) / period + 1;
        Some(at.saturating_add(passed.saturating_mul(period)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScheduledDto {
    pub(crate) id: String,
    /// A profile, or a group after `group:`.
    pub(crate) talk: String,
    pub(crate) text: String,
    /// Unix seconds.
    pub(crate) at: u64,
    /// Lists saved before this was known repeat nothing.
    #[serde(default)]
    pub(crate) repeat: Repeat,
}

fn read_list(store: &Store) -> Result<Vec<ScheduledDto>, connect_store::StoreError> {
    let stored = store.setting(SETTING)?;
    let parse = |stored: Vec<u8>| serde_json::from_slice(&stored).ok();
    Ok(stored.and_then(parse).unwrap_or_default())
}

async fn send_one(messenger: &Messenger, message: &ScheduledDto) -> Result<(), Code> {
    let text = message.text.clone();
    if let Some(group) = message.talk.strip_prefix("group:") {
        let draft = GroupDraft {
            text,
            files: Vec::new(),
            reply_to: None,
            quiet: false,
            channel: None,
        };
        messenger.send_to_group(parse_group(group)?, draft).await?;
    } else {
        let draft = Draft {
            text,
            files: Vec::new(),
            reply_to: None,
            quiet: false,
        };
        messenger.send(parse_profile(&message.talk)?, draft).await?;
    }
    Ok(())
}

impl App {
    /// Those that wait, the next one first.
    pub(crate) async fn scheduled(&self) -> Result<Vec<ScheduledDto>, Code> {
        Ok(self.messenger()?.read(read_list).await?)
    }

    async fn change_scheduled(
        &self,
        messenger: &Messenger,
        change: impl FnOnce(&mut Vec<ScheduledDto>) -> Result<(), Code>,
    ) -> Result<(), Code> {
        let _scheduling = self.scheduling.lock().await;
        let mut list = messenger.read(read_list).await?;
        change(&mut list)?;
        list.sort_by_key(|message| message.at);
        let value = serde_json::to_vec(&list).map_err(|_| Failure::Internal)?;
        messenger.save_setting(SETTING, value).await?;
        self.rescheduled.notify_one();
        Ok(())
    }

    pub(crate) async fn schedule(
        &self,
        talk: &str,
        text: String,
        at: u64,
        repeat: Repeat,
    ) -> Result<(), Code> {
        let text = text.trim().to_owned();
        if text.is_empty() || text.len() > MAX_TEXT_LEN {
            return Err(Code::TextTooLong);
        }
        match talk.strip_prefix("group:") {
            Some(group) => drop(parse_group(group)?),
            None => drop(parse_profile(talk)?),
        }
        let message = ScheduledDto {
            id: random_name()?,
            talk: talk.to_owned(),
            text,
            at,
            repeat,
        };
        let messenger = self.messenger()?;
        let add = |list: &mut Vec<ScheduledDto>| {
            if list.len() >= MAX_SCHEDULED {
                return Err(Code::TooManyScheduled);
            }
            list.push(message);
            Ok(())
        };
        self.change_scheduled(&messenger, add).await
    }

    pub(crate) async fn unschedule(&self, id: &str) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let remove = |list: &mut Vec<ScheduledDto>| {
            list.retain(|message| message.id != id);
            Ok(())
        };
        self.change_scheduled(&messenger, remove).await
    }

    /// For a conversation that was emptied or removed.
    pub(super) async fn unschedule_talk(&self, talk: &str) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let remove = |list: &mut Vec<ScheduledDto>| {
            list.retain(|message| message.talk != talk);
            Ok(())
        };
        self.change_scheduled(&messenger, remove).await
    }

    /// Sends what is due. What cannot be sent stays, and the user sees it in the
    /// list and may call it back.
    pub(super) async fn send_due(&self, messenger: &Messenger) {
        let Ok(list) = messenger.read(read_list).await else {
            return;
        };
        for message in list.iter().filter(|message| message.at <= now()) {
            let _scheduling = self.scheduling.lock().await;
            // It may have been called back since the list was read.
            let Ok(mut current) = messenger.read(read_list).await else {
                return;
            };
            if !current.contains(message) || send_one(messenger, message).await.is_err() {
                continue;
            }
            current.retain(|other| other.id != message.id);
            if let Some(at) = message.repeat.next(message.at, now()) {
                current.push(ScheduledDto {
                    at,
                    ..message.clone()
                });
                current.sort_by_key(|other| other.at);
            }
            if let Ok(value) = serde_json::to_vec(&current) {
                let _ = messenger.save_setting(SETTING, value).await;
            }
        }
    }

    pub(super) async fn send_scheduled(self: Arc<Self>, messenger: Messenger) {
        loop {
            self.send_due(&messenger).await;
            let list = messenger.read(read_list).await.unwrap_or_default();
            let ahead = list
                .iter()
                .filter_map(|message| message.at.checked_sub(now()));
            // What is overdue and still here could not be sent.
            let next = ahead.filter(|ahead| *ahead > 0).min();
            let wait = next.map_or(LOOK_AGAIN, |ahead| {
                LOOK_AGAIN.min(Duration::from_secs(ahead))
            });
            // Either is a reason to look.
            let _ = timeout(wait, self.rescheduled.notified()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Repeat;

    #[test]
    fn what_was_missed_is_not_sent_again_and_again() {
        let day = 24 * 60 * 60;
        assert_eq!(Repeat::Never.next(10, 20), None);
        assert_eq!(Repeat::Daily.next(10, 10), Some(10 + day));
        assert_eq!(Repeat::Daily.next(10, 10 + 3 * day + 5), Some(10 + 4 * day));
        assert_eq!(Repeat::Weekly.next(10, 11), Some(10 + 7 * day));
    }
}
