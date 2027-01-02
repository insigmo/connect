//! What the user should hear about while they do not look at the app.
//!
//! The messenger only says that something has changed. Whether that is news is
//! found out by comparing the list of conversations with the one before.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use connect_messenger::Messenger;
use connect_store::{PageStart, Store, StoreError};
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use super::{
    App, NAME,
    groups::{StandingDto, parse_group},
    shelf::read_shelf,
};
use crate::{
    dto::{AppEvent, Overview, parse_profile},
    error::Code,
};

/// Name of the setting in the profile.
const SETTING: &str = "notices";
/// Several messages often arrive together. They become one notice.
const PAUSE: Duration = Duration::from_millis(300);

/// How much a notice tells to whoever sees the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum NoticesDto {
    /// Who wrote, and what.
    #[default]
    Full,
    /// Only that something has arrived.
    Plain,
    Off,
}

/// Something new. The texts around it belong to whoever shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts for the interface"
)]
pub(crate) struct NoticeDto {
    /// The conversation: a profile, or a group after `group:`. A later notice
    /// about it takes the place of an earlier one.
    pub(crate) talk: String,
    /// Somebody asks to become a contact. Otherwise it is about messages.
    pub(crate) request: bool,
    pub(crate) group: bool,
    /// Of the person or the group, if it may be shown.
    pub(crate) title: Option<String>,
    /// Who wrote it in a group.
    pub(crate) author: Option<String>,
    pub(crate) text: Option<String>,
    pub(crate) file: Option<String>,
    pub(crate) missed_call: bool,
    /// Everything new asks to make no sound.
    pub(crate) quiet: bool,
    /// Messages that the user has not read.
    pub(crate) unread: u64,
    /// How many of them have come since the last look.
    #[serde(skip)]
    pub(crate) fresh: u64,
}

impl NoticeDto {
    /// Without anything that says who wrote or what.
    fn plain(self) -> Self {
        Self {
            title: None,
            author: None,
            text: None,
            file: None,
            ..self
        }
    }
}

/// The unread messages of every conversation at the last look.
#[derive(Default)]
pub(super) struct Seen(Option<HashMap<String, u64>>);

#[derive(Default)]
pub(super) struct News {
    new: Vec<NoticeDto>,
    /// Conversations whose notices are out of date.
    gone: Vec<String>,
}

impl Seen {
    /// The first look only remembers: what was unread before is no news.
    fn compare(&mut self, overview: &Overview) -> News {
        let mut news = News::default();
        let current = standing(overview);
        let counts = current
            .iter()
            .map(|notice| (notice.talk.clone(), notice.unread));
        let before = self.0.replace(counts.collect());
        let Some(before) = before else {
            return news;
        };
        let talks: HashSet<_> = current.iter().map(|notice| notice.talk.clone()).collect();
        for notice in current {
            let earlier = before.get(&notice.talk).copied().unwrap_or_default();
            if notice.unread > earlier {
                let fresh = notice.unread - earlier;
                news.new.push(NoticeDto { fresh, ..notice });
            } else if notice.unread == 0 && earlier > 0 {
                news.gone.push(notice.talk);
            }
        }
        // A request that was answered, or a contact that was removed.
        let left = before.into_iter().filter(|(_, unread)| *unread > 0);
        let left = left.map(|(talk, _)| talk);
        news.gone.extend(left.filter(|talk| !talks.contains(talk)));
        news
    }
}

/// One notice for everything that could have news, also if it has none.
fn standing(overview: &Overview) -> Vec<NoticeDto> {
    let people = overview.people.iter().filter(|person| !person.blocked);
    let people = people.map(|person| {
        // The user may have written since. Then the text is not the news.
        let last = person.last.as_ref();
        let last = last.filter(|last| !last.mine && !last.deleted);
        NoticeDto {
            talk: person.id.clone(),
            title: Some(person.name.clone()),
            text: last.map(|last| last.text.clone()),
            file: last.and_then(|last| last.file_name.clone()),
            missed_call: last.is_some_and(|last| last.call.is_some()),
            unread: person.unread,
            ..NoticeDto::default()
        }
    });
    let groups = overview.groups.iter();
    let groups = groups.filter(|group| group.standing != StandingDto::Gone);
    let groups = groups.map(|group| {
        let last = group.last.as_ref();
        let last = last.filter(|last| !last.mine && !last.deleted && !last.hidden);
        let is_invited = group.standing == StandingDto::Invited;
        NoticeDto {
            talk: format!("group:{}", group.id),
            request: is_invited,
            group: true,
            title: group.name.clone(),
            author: last.and_then(|last| last.author.name.clone()),
            text: last.map(|last| last.text.clone()),
            file: last.and_then(|last| last.file_name.clone()),
            missed_call: false,
            quiet: false,
            unread: if is_invited { 1 } else { group.unread },
            fresh: 0,
        }
    });
    let requests = overview.requests.iter();
    let requests = requests.filter(|request| !request.approved);
    let requests = requests.map(|request| NoticeDto {
        talk: format!("request:{}", request.id),
        request: true,
        title: Some(request.name.clone()),
        unread: 1,
        ..NoticeDto::default()
    });
    people.chain(groups).chain(requests).collect()
}

/// More new messages than this are not searched for a mention.
const MENTION_DEPTH: u64 = 50;

/// Whether `text` calls the one with this name: `@` and the whole name, which no
/// letter or digit touches from outside.
fn mentions(text: &str, name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    let wanted = format!("@{}", name.to_lowercase());
    text.match_indices(&wanted).any(|(at, found)| {
        !text[..at].ends_with(char::is_alphanumeric)
            && !text[at + found.len()..].starts_with(char::is_alphanumeric)
    })
}

/// Whether one of the new messages of a group calls the owner.
fn is_called(store: &Store, notice: &NoticeDto, name: &str) -> Result<bool, StoreError> {
    let group = notice
        .talk
        .strip_prefix("group:")
        .and_then(|group| parse_group(group).ok());
    let Some(group) = group.filter(|_| !notice.request) else {
        return Ok(false);
    };
    let depth = usize::try_from(notice.fresh.min(MENTION_DEPTH)).unwrap_or_default();
    let newest = store.group_messages(&group, PageStart::Newest, depth)?;
    let calls = newest
        .iter()
        .filter(|message| !message.is_blocked && message.withheld.is_none());
    Ok(calls
        .into_iter()
        .any(|message| mentions(&message.content.text, name)))
}

/// Whether all the new messages of a conversation ask to make no sound. What the
/// rules of a group hold back makes none either.
fn is_quiet(store: &Store, notice: &NoticeDto) -> Result<bool, StoreError> {
    if notice.request {
        return Ok(false);
    }
    let depth = usize::try_from(notice.fresh.min(MENTION_DEPTH)).unwrap_or_default();
    let owner = store.owner();
    let new: Vec<bool> = if let Some(group) = notice.talk.strip_prefix("group:") {
        let Ok(group) = parse_group(group) else {
            return Ok(false);
        };
        let newest = store.group_messages(&group, PageStart::Newest, depth)?;
        let others = newest.iter().filter(|message| message.author != owner);
        others
            .map(|message| message.quiet || message.withheld.is_some())
            .collect()
    } else {
        let Ok(contact) = parse_profile(&notice.talk) else {
            return Ok(false);
        };
        let newest = store.messages(&contact, PageStart::Newest, depth)?;
        let others = newest
            .iter()
            .filter(|message| message.reference.author != owner);
        others.map(|message| message.quiet).collect()
    };
    Ok(!new.is_empty() && new.into_iter().all(|quiet| quiet))
}

fn read_setting(store: &Store) -> Result<NoticesDto, StoreError> {
    let stored = store.setting(SETTING)?;
    let parse = |stored: Vec<u8>| serde_json::from_slice(&stored).ok();
    Ok(stored.and_then(parse).unwrap_or_default())
}

impl App {
    /// Whether somebody can see the interface.
    pub(crate) fn set_visible(&self, visible: bool) {
        self.is_visible.store(visible, Ordering::Relaxed);
        // The page of a computer knows whether it has the focus.
        if cfg!(mobile) {
            (self.report)(AppEvent::Visible { on: visible });
        }
    }

    /// Something has changed that may be news.
    pub(super) fn may_have_news(&self) {
        self.changed.notify_one();
    }

    pub(super) async fn watch_news(self: Arc<Self>, messenger: Messenger) {
        let mut seen = Seen::default();
        loop {
            // A failure of the storage is reported where it happens.
            let read = |store: &Store| {
                let muted = read_shelf(store)?.muted;
                let name = store.setting(NAME)?.unwrap_or_default();
                Ok((Overview::read(store)?, read_setting(store)?, muted, name))
            };
            if let Ok((overview, notices, muted, name)) = messenger.read(read).await {
                let News { new, gone } = seen.compare(&overview);
                let name = String::from_utf8(name).unwrap_or_default();
                // Whoever is called hears of it also from a group without sound.
                let heard = move |store: &Store| {
                    let mut heard = Vec::new();
                    for notice in new {
                        let is_wanted = notice.request
                            || !muted.contains(&notice.talk)
                            || is_called(store, &notice, &name)?;
                        if is_wanted {
                            let quiet = is_quiet(store, &notice)?;
                            heard.push(NoticeDto { quiet, ..notice });
                        }
                    }
                    Ok(heard)
                };
                let new = messenger.read(heard).await.unwrap_or_default();
                for talk in gone {
                    (self.report)(AppEvent::NoticeGone { talk });
                }
                if notices != NoticesDto::Off && !self.is_visible.load(Ordering::Relaxed) {
                    for notice in new {
                        // Behind the password nobody reads who wrote or what.
                        let is_plain = notices == NoticesDto::Plain || self.state().is_covered;
                        let notice = if is_plain { notice.plain() } else { notice };
                        (self.report)(AppEvent::Notice { notice });
                    }
                }
            }
            self.changed.notified().await;
            sleep(PAUSE).await;
        }
    }

    pub(crate) async fn notices(&self) -> Result<NoticesDto, Code> {
        Ok(self.messenger()?.read(read_setting).await?)
    }

    pub(crate) async fn set_notices(&self, notices: NoticesDto) -> Result<(), Code> {
        let value = serde_json::to_vec(&notices).unwrap_or_default();
        self.messenger()?.save_setting(SETTING, value).await?;
        self.tell_background().await;
        Ok(())
    }

    /// Says whether the app has to go on while nobody looks at it.
    pub(super) async fn tell_background(&self) {
        let is_locked = self.messenger().map_or(true, |known| known.is_locked());
        let notices = self.notices().await.unwrap_or(NoticesDto::Off);
        let on = !is_locked && notices != NoticesDto::Off;
        (self.report)(AppEvent::Background { on });
    }

    /// The user pressed a notice. The interface opens the conversation.
    #[cfg_attr(
        any(target_os = "windows", target_os = "linux"),
        allow(dead_code, reason = "a notice there cannot be pressed yet")
    )]
    pub(crate) fn open_talk(&self, talk: String) {
        self.state().opened_talk = Some(talk);
        (self.report)(AppEvent::TalkOpened);
    }

    pub(crate) fn take_opened_talk(&self) -> Option<String> {
        self.state().opened_talk.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{LastMessageDto, PersonDto, RequestDto};

    fn person(id: &str, unread: u64, text: &str) -> PersonDto {
        PersonDto {
            pinned: None,
            id: id.into(),
            name: format!("Name of {id}"),
            blocked: false,
            quantum_safe: false,
            online: false,
            seen_at: None,
            unread,
            added_at: 0,
            last: Some(LastMessageDto::for_test(text)),
            photo: None,
            about: String::new(),
        }
    }

    fn overview(people: Vec<PersonDto>, requests: Vec<RequestDto>) -> Overview {
        Overview {
            people,
            requests,
            followed: Vec::new(),
            groups: Vec::new(),
        }
    }

    #[test]
    fn only_a_growing_number_is_news() {
        let mut seen = Seen::default();
        let mut look = |unread, text| {
            let news = seen.compare(&overview(vec![person("a", unread, text)], Vec::new()));
            let texts: Vec<_> = news.new.into_iter().filter_map(|new| new.text).collect();
            (texts, news.gone)
        };
        let nothing = (Vec::<String>::new(), Vec::<String>::new());
        // What was unread at the start is known.
        assert_eq!(look(2, "old"), nothing);
        assert_eq!(look(2, "old, but changed"), nothing);
        assert_eq!(look(3, "new"), (vec!["new".to_owned()], Vec::new()));
        assert_eq!(look(3, "new"), nothing);
        assert_eq!(look(0, "new"), (Vec::new(), vec!["a".to_owned()]));
        assert_eq!(look(0, "new"), nothing);
        assert_eq!(look(1, "again"), (vec!["again".to_owned()], Vec::new()));
    }

    #[test]
    fn blocked_people_are_not_heard() {
        let mut seen = Seen::default();
        seen.compare(&overview(Vec::new(), Vec::new()));
        let mut blocked = person("a", 1, "x");
        blocked.blocked = true;
        let news = seen.compare(&overview(vec![blocked], Vec::new()));
        assert!(news.new.is_empty());
    }

    #[test]
    fn a_request_is_news_until_it_is_answered() {
        let request = |approved| RequestDto {
            id: "b".into(),
            name: "B".into(),
            received_at: 0,
            approved,
        };
        let mut seen = Seen::default();
        seen.compare(&overview(Vec::new(), Vec::new()));
        let news = seen.compare(&overview(Vec::new(), vec![request(false)]));
        assert_eq!(news.new.len(), 1);
        assert!(news.new[0].request && news.new[0].text.is_none());
        let news = seen.compare(&overview(Vec::new(), vec![request(true)]));
        assert!(news.new.is_empty());
        assert_eq!(news.gone, ["request:b"]);
    }

    #[test]
    fn a_plain_notice_names_nobody() {
        let mut seen = Seen::default();
        seen.compare(&overview(Vec::new(), Vec::new()));
        let mut news = seen.compare(&overview(vec![person("a", 4, "secret")], Vec::new()));
        let notice = serde_json::to_string(&news.new.remove(0).plain()).unwrap();
        assert!(!notice.contains("secret") && !notice.contains("Name"));
        assert!(notice.contains("\"unread\":4"));
    }

    #[test]
    fn a_mention_is_the_whole_name_after_an_at_sign() {
        assert!(mentions("@Олег, ты где?", "Олег"));
        assert!(mentions("спроси @анна петровна!", "Анна Петровна"));
        assert!(!mentions("@Олегович пришёл", "Олег"));
        assert!(!mentions("пиши на a@oleg.ru", "oleg"));
        assert!(!mentions("Олег, ты где?", "Олег"));
        assert!(!mentions("@", ""));
    }
}
