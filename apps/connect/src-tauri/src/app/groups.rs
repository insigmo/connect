//! Groups for the interface. The other half of the shapes is in
//! `src/backend/types.ts`.
//!
//! A member is shown under the name that the owner gave them as a contact, or else under
//! the one that they use in the group. That one nobody has checked, so the interface says
//! who is no contact.

use std::collections::HashMap;

use crate::{calls::Part, files};
use connect_core::{
    group_log::{EntryHash, GroupId},
    group_state::{GroupDenied, Role},
    identity::ProfileId,
};
use connect_messenger::GroupDraft;
use connect_store::{
    ContactState, Deed, Drawn, Group, GroupMember, GroupMessage, GroupRules, GroupStanding,
    Position, Store, StoreError, Stroke, Withheld,
};
use serde::{Deserialize, Serialize};

use super::App;
use crate::{
    dto::{
        AppEvent, DeliveryDto, DraftDto, FileDto, PageStartDto, QuoteState, from_hex, hex,
        parse_hash, parse_profile, shortened,
    },
    error::Code,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StandingDto {
    Invited,
    Joined,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RoleDto {
    Member,
    Admin,
    Creator,
}

impl From<Role> for RoleDto {
    fn from(role: Role) -> Self {
        match role {
            Role::Member => Self::Member,
            Role::Admin => Self::Admin,
            Role::Creator => Self::Creator,
        }
    }
}

/// Somebody in a group. Without a name nobody has told one yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AuthorDto {
    id: String,
    pub(super) name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts for the interface"
)]
pub(crate) struct MemberDto {
    #[serde(flatten)]
    who: AuthorDto,
    mine: bool,
    role: RoleDto,
    /// Whether they have accepted the invitation.
    joined: bool,
    /// There is no room for them yet.
    waiting: bool,
    blocked: bool,
    /// Whether the owner knows them apart from the group.
    contact: bool,
    /// They have signed contradicting entries.
    split: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastInGroupDto {
    pub(super) mine: bool,
    pub(super) author: AuthorDto,
    pub(super) text: String,
    pub(super) file_name: Option<String>,
    pub(super) deleted: bool,
    pub(super) hidden: bool,
    at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupDto {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) standing: StandingDto,
    role: Option<RoleDto>,
    invited_by: Vec<AuthorDto>,
    /// Those who belong to it now.
    members: Vec<MemberDto>,
    pub(super) unread: u64,
    pub(super) last: Option<LastInGroupDto>,
    added_at: u64,
    /// The group of one for what the owner saves for themselves.
    saved: bool,
    /// The message that everyone sees pinned.
    pinned: Option<GroupQuoteDto>,
    rules: RulesDto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WithheldDto {
    TooSoon,
    FileTooLarge,
    Word,
}

impl From<Withheld> for WithheldDto {
    fn from(reason: Withheld) -> Self {
        match reason {
            Withheld::TooSoon => Self::TooSoon,
            Withheld::FileTooLarge => Self::FileTooLarge,
            Withheld::Word => Self::Word,
        }
    }
}

/// The rules of a group. Zero and nothing mean that there is no such rule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RulesDto {
    slow_seconds: u32,
    max_file_bytes: u64,
    words: Vec<String>,
    welcome: String,
    banned: Vec<AuthorDto>,
    channels: Vec<String>,
}

/// New rules, as the interface hands them over.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RulesInput {
    pub(crate) slow_seconds: u32,
    pub(crate) max_file_bytes: u64,
    pub(crate) words: Vec<String>,
    pub(crate) welcome: String,
    pub(crate) banned: Vec<String>,
    pub(crate) channels: Vec<String>,
}

/// A stroke to be drawn on the board.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct StrokeDto {
    pub(crate) color: u8,
    pub(crate) width: u8,
    pub(crate) points: Vec<(u16, u16)>,
}

/// A stroke that is on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DrawnDto {
    pub(crate) id: String,
    pub(crate) mine: bool,
    pub(crate) color: u8,
    pub(crate) width: u8,
    pub(crate) points: Vec<(u16, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupQuoteDto {
    mine: bool,
    id: String,
    author: Option<AuthorDto>,
    state: QuoteState,
    text: String,
    file_name: Option<String>,
    position: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct GroupReactionDto {
    mine: bool,
    author: AuthorDto,
    reaction: String,
}

/// Has everything that a message between two people has, and the author.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts for the interface"
)]
pub(crate) struct GroupMessageDto {
    mine: bool,
    id: String,
    author: AuthorDto,
    position: i64,
    text: String,
    sent_at: u64,
    stored_at: u64,
    edited: bool,
    deleted: bool,
    /// The owner has blocked the author. The content is left out.
    hidden: bool,
    /// Why the rules of the group hold it back, if they do.
    withheld: Option<WithheldDto>,
    /// The channel it was written in.
    channel: Option<String>,
    delivery: DeliveryDto,
    received: usize,
    recipients: usize,
    reply_to: Option<GroupQuoteDto>,
    reactions: Vec<GroupReactionDto>,
    files: Vec<FileDto>,
    /// There are no calls here.
    call: Option<()>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RecipientDto {
    #[serde(flatten)]
    who: AuthorDto,
    received: bool,
}

/// Something missing that somebody else says to have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct GapDto {
    #[serde(flatten)]
    who: AuthorDto,
    count: u64,
}

/// One thing that was done to a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LogEntryDto {
    by: AuthorDto,
    mine: bool,
    at: u64,
    kind: DeedDto,
    /// Whom it was done to.
    who: Option<AuthorDto>,
    /// The new name.
    name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeedDto {
    Created,
    Renamed,
    Added,
    Removed,
    Appointed,
    Dismissed,
    Left,
    Rules,
}

/// The channels as the user typed them, without what is empty or twice there.
fn named_channels(typed: &[String]) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for name in typed.iter().map(|name| name.trim()) {
        if !name.is_empty() && !named.iter().any(|known| known == name) {
            named.push(name.to_owned());
        }
    }
    named
}

/// What people are called in one group.
struct Names(HashMap<ProfileId, String>);

impl Names {
    fn read(store: &Store, group: &Group) -> Result<Self, StoreError> {
        let members = group.members.iter();
        let mut names: HashMap<_, _> = members
            .filter_map(|member| Some((member.profile, member.name.clone()?)))
            .collect();
        for contact in store.contacts()? {
            if contact.state != ContactState::Request {
                names.insert(contact.profile, contact.name);
            }
        }
        Ok(Self(names))
    }

    fn of(&self, profile: ProfileId) -> AuthorDto {
        AuthorDto {
            id: profile.to_string(),
            name: self.0.get(&profile).cloned(),
        }
    }
}

fn first_file(message: &GroupMessage) -> Option<String> {
    let first = message.content.attachments.first();
    first.map(|file| file.file_name.clone())
}

impl GroupDto {
    pub(crate) fn read_all(store: &Store) -> Result<Vec<Self>, StoreError> {
        let groups = store.groups()?.into_iter();
        groups.map(|group| Self::read(store, group)).collect()
    }

    fn read(store: &Store, group: Group) -> Result<Self, StoreError> {
        let owner = store.owner();
        let names = Names::read(store, &group)?;
        let mut members = Vec::new();
        for member in &group.members {
            let GroupMember {
                profile,
                role,
                has_joined,
                is_waiting,
                is_blocked,
                is_split,
                ..
            } = *member;
            let role = role.or(is_waiting.then_some(Role::Member));
            let Some(role) = role else {
                continue;
            };
            let contact = store.contact(&profile)?;
            members.push(MemberDto {
                who: names.of(profile),
                mine: profile == owner,
                role: role.into(),
                joined: has_joined,
                waiting: is_waiting,
                blocked: is_blocked,
                contact: contact.is_some_and(|contact| contact.state != ContactState::Request),
                split: is_split,
            });
        }
        let last = group.last.as_ref().map(|message| LastInGroupDto {
            mine: message.author == owner,
            author: names.of(message.author),
            text: shown_text(message),
            file_name: first_file(message).filter(|_| !message.is_blocked),
            deleted: message.deleted,
            hidden: message.is_blocked || message.withheld.is_some(),
            at: message.stored_at,
        });
        let saved = store.setting(SAVED)?.as_deref() == Some(group.id.as_bytes());
        let pinned = store.group_pinned(&group.id)?;
        let pinned = pinned.map(|target| quote(store, &group.id, &names, target));
        let pinned = pinned
            .transpose()?
            .filter(|quote| quote.state == QuoteState::Known);
        let rules = store.group_rules(&group.id)?;
        let rules = RulesDto {
            slow_seconds: rules.slow_seconds,
            max_file_bytes: rules.max_file_bytes,
            words: rules.words,
            welcome: rules.welcome,
            banned: rules.banned.into_iter().map(|one| names.of(one)).collect(),
            channels: rules.channels,
        };
        Ok(Self {
            rules,
            saved,
            pinned,
            id: hex(group.id.as_bytes()),
            name: group.name,
            standing: match group.standing {
                GroupStanding::Invited => StandingDto::Invited,
                GroupStanding::Joined => StandingDto::Joined,
                GroupStanding::Gone => StandingDto::Gone,
            },
            role: group.role.map(Into::into),
            invited_by: group.invited_by.iter().map(|by| names.of(*by)).collect(),
            members,
            unread: group.unread,
            last,
            added_at: group.added_at,
        })
    }
}

/// The start of a text, unless its author is blocked.
fn shown_text(message: &GroupMessage) -> String {
    if message.is_blocked {
        String::new()
    } else {
        shortened(&message.content.text)
    }
}

impl GroupMessageDto {
    fn read(
        store: &Store,
        group: &GroupId,
        names: &Names,
        message: GroupMessage,
    ) -> Result<Self, StoreError> {
        let owner = store.owner();
        let hidden = message.is_blocked;
        let reply_to = match message.content.reply_to {
            Some(target) if !hidden => Some(quote(store, group, names, target)?),
            _ => None,
        };
        let files = message.content.attachments.into_iter();
        let files = files.zip(message.file_states).filter(|_| !hidden);
        let reactions = message.reactions.into_iter();
        Ok(Self {
            mine: message.author == owner,
            id: hex(message.id.as_bytes()),
            author: names.of(message.author),
            position: message.position.number(),
            text: if hidden {
                String::new()
            } else {
                message.content.text
            },
            sent_at: message.sent_at,
            stored_at: message.stored_at,
            edited: message.edited,
            deleted: message.deleted,
            hidden,
            withheld: message.withheld.filter(|_| !hidden).map(Into::into),
            channel: message.content.channel.clone().filter(|_| !hidden),
            // Alone in a group there is nobody to wait for.
            delivery: if message.received == 0 && message.recipients > 0 {
                DeliveryDto::Waiting
            } else {
                DeliveryDto::Delivered
            },
            received: message.received,
            recipients: message.recipients,
            reply_to,
            reactions: reactions
                .map(|given| GroupReactionDto {
                    mine: given.author == owner,
                    author: names.of(given.author),
                    reaction: given.reaction,
                })
                .collect(),
            files: files
                .map(|(file, state)| FileDto {
                    hash: file.hash.to_string(),
                    name: file.file_name,
                    size: file.size,
                    state: state.into(),
                })
                .collect(),
            call: None,
        })
    }
}

/// The start of an answered message.
fn quote(
    store: &Store,
    group: &GroupId,
    names: &Names,
    target: EntryHash,
) -> Result<GroupQuoteDto, StoreError> {
    let id = hex(target.as_bytes());
    let found = store.group_message(group, &target)?;
    let Some(message) = found.filter(|message| !message.is_blocked) else {
        return Ok(GroupQuoteDto {
            mine: false,
            id,
            author: None,
            state: QuoteState::Unknown,
            text: String::new(),
            file_name: None,
            position: None,
        });
    };
    Ok(GroupQuoteDto {
        mine: message.author == store.owner(),
        id,
        author: Some(names.of(message.author)),
        state: if message.deleted {
            QuoteState::Deleted
        } else {
            QuoteState::Known
        },
        text: shortened(&message.content.text),
        file_name: first_file(&message),
        position: Some(message.position.number()),
    })
}

pub(super) fn parse_group(text: &str) -> Result<GroupId, Code> {
    from_hex(text)
        .map(GroupId::from_bytes)
        .ok_or(Code::UnknownGroup)
}

fn parse_entry(text: &str) -> Result<EntryHash, Code> {
    from_hex(text)
        .map(EntryHash::from_bytes)
        .ok_or(Code::UnknownMessage)
}

impl From<GroupDenied> for Code {
    fn from(denied: GroupDenied) -> Self {
        match denied {
            GroupDenied::NotMember => Self::NotInGroup,
            GroupDenied::AlreadyMember => Self::AlreadyMember,
            GroupDenied::Full => Self::GroupFull,
            GroupDenied::InvalidName => Self::InvalidName,
            _ => Self::NotAllowed,
        }
    }
}

/// The setting with the id of the group of [`App::saved_messages`].
const SAVED: &str = "saved-group";
/// A group needs a name. The interface shows one in its own language.
const SAVED_NAME: &str = "Избранное";

impl App {
    pub(crate) async fn create_group(
        &self,
        name: String,
        members: &[String],
    ) -> Result<String, Code> {
        let members: Result<Vec<_>, _> = members.iter().map(|id| parse_profile(id)).collect();
        let group = self.messenger()?.create_group(name, members?).await?;
        Ok(hex(group.as_bytes()))
    }

    /// The group of one for what the owner saves for themselves. It is made when
    /// it is first wanted.
    pub(crate) async fn saved_messages(&self) -> Result<String, Code> {
        // Two quick presses must not make two.
        let _one = self.saving.lock().await;
        let messenger = self.messenger()?;
        let read = |store: &Store| {
            let saved = store.setting(SAVED)?;
            let groups = store.groups()?.into_iter();
            let mut ids = groups.map(|group| group.id);
            Ok(ids.find(|id| saved.as_deref() == Some(id.as_bytes())))
        };
        if let Some(group) = messenger.read(read).await? {
            return Ok(hex(group.as_bytes()));
        }
        let group = messenger
            .create_group(SAVED_NAME.into(), Vec::new())
            .await?;
        messenger
            .save_setting(SAVED, group.as_bytes().to_vec())
            .await?;
        // The list of chats was read before it was marked.
        (self.report)(AppEvent::Groups);
        Ok(hex(group.as_bytes()))
    }

    pub(crate) async fn add_to_group(&self, group: &str, contact: &str) -> Result<(), Code> {
        let (group, contact) = (parse_group(group)?, parse_profile(contact)?);
        let messenger = self.messenger()?;
        let saved = messenger.read(|store| store.setting(SAVED)).await?;
        // What was saved for oneself must not reach anybody.
        if saved.as_deref() == Some(group.as_bytes()) {
            return Err(Code::NotAllowed);
        }
        Ok(messenger.add_to_group(group, contact).await?)
    }

    pub(crate) async fn remove_from_group(&self, group: &str, member: &str) -> Result<(), Code> {
        let (group, member) = (parse_group(group)?, parse_profile(member)?);
        Ok(self.messenger()?.remove_from_group(group, member).await?)
    }

    pub(crate) async fn set_group_admin(
        &self,
        group: &str,
        member: &str,
        is_admin: bool,
    ) -> Result<(), Code> {
        let (group, member) = (parse_group(group)?, parse_profile(member)?);
        let messenger = self.messenger()?;
        Ok(messenger.set_group_admin(group, member, is_admin).await?)
    }

    pub(crate) async fn rename_group(&self, group: &str, name: String) -> Result<(), Code> {
        let group = parse_group(group)?;
        Ok(self.messenger()?.rename_group(group, name).await?)
    }

    pub(crate) async fn join_group(&self, group: &str) -> Result<(), Code> {
        Ok(self.messenger()?.join_group(parse_group(group)?).await?)
    }

    pub(crate) async fn leave_group(&self, group: &str) -> Result<(), Code> {
        Ok(self.messenger()?.leave_group(parse_group(group)?).await?)
    }

    pub(crate) async fn delete_group(&self, group: &str) -> Result<(), Code> {
        Ok(self.messenger()?.delete_group(parse_group(group)?).await?)
    }

    pub(crate) async fn group_messages(
        &self,
        group: &str,
        channel: Option<String>,
        start: PageStartDto,
        limit: usize,
    ) -> Result<Vec<GroupMessageDto>, Code> {
        let id = parse_group(group)?;
        let read = move |store: &Store| {
            let group = store.group(&id)?.ok_or(StoreError::UnknownGroup)?;
            let names = Names::read(store, &group)?;
            let messages = store
                .group_channel_messages(&id, channel.as_deref(), start.into(), limit)?
                .into_iter();
            messages
                .map(|message| GroupMessageDto::read(store, &id, &names, message))
                .collect()
        };
        Ok(self.messenger()?.read(read).await?)
    }

    /// What is on the board of a group, the lowest layer first.
    pub(crate) async fn group_board(&self, group: &str) -> Result<Vec<DrawnDto>, Code> {
        let id = parse_group(group)?;
        let messenger = self.messenger()?;
        let owner = messenger.profile();
        let read = move |store: &Store| store.group_board(&id);
        let drawn = messenger.read(read).await?;
        let dto = |drawn: Drawn| DrawnDto {
            id: hex(drawn.id.as_bytes()),
            mine: drawn.author == owner,
            color: drawn.stroke.color,
            width: drawn.stroke.width,
            points: drawn.stroke.points,
        };
        Ok(drawn.into_iter().map(dto).collect())
    }

    pub(crate) async fn draw_on_board(&self, group: &str, stroke: StrokeDto) -> Result<(), Code> {
        let group = parse_group(group)?;
        let stroke = Stroke {
            color: stroke.color,
            width: stroke.width,
            points: stroke.points,
        };
        self.messenger()?.draw_on_board(group, stroke).await?;
        Ok(())
    }

    pub(crate) async fn erase_from_board(&self, group: &str, ids: Vec<String>) -> Result<(), Code> {
        let group = parse_group(group)?;
        let strokes = ids
            .iter()
            .map(|id| parse_entry(id))
            .collect::<Result<_, _>>()?;
        self.messenger()?.erase_from_board(group, strokes).await?;
        Ok(())
    }

    /// Keeps the recording of a call in the saved messages.
    pub(super) async fn save_recording(&self, parts: Vec<Part>) -> Result<(), Code> {
        let folder = self.folder.join("recording");
        std::fs::create_dir_all(&folder).map_err(|_| Code::Storage)?;
        for Part { name, content } in parts {
            let path = folder.join(files::random_name()?);
            std::fs::write(&path, content).map_err(|_| Code::Storage)?;
            self.move_to_saved(path, name).await?;
        }
        Ok(())
    }

    pub(crate) async fn send_to_group(&self, group: &str, draft: DraftDto) -> Result<(), Code> {
        let group = parse_group(group)?;
        let reply_to = draft.reply_to.as_ref().map(|to| parse_entry(&to.id));
        let outgoing = GroupDraft {
            text: draft.text,
            files: self.paths.outgoing(&draft.files)?,
            reply_to: reply_to.transpose()?,
            quiet: draft.quiet,
            channel: draft.channel,
        };
        self.messenger()?.send_to_group(group, outgoing).await?;
        self.paths.forget(&draft.files);
        Ok(())
    }

    /// Pins a message for the whole group, or takes the pin away.
    pub(crate) async fn pin_in_group(
        &self,
        group: &str,
        message: Option<&str>,
    ) -> Result<(), Code> {
        let group = parse_group(group)?;
        let message = message.map(parse_entry).transpose()?;
        Ok(self.messenger()?.pin_in_group(group, message).await?)
    }

    /// Gives the group other rules.
    pub(crate) async fn set_group_rules(&self, group: &str, rules: RulesInput) -> Result<(), Code> {
        let group = parse_group(group)?;
        let words = rules.words.iter().map(|word| word.trim().to_owned());
        let banned = rules.banned.iter().map(|one| parse_profile(one));
        let rules = GroupRules {
            slow_seconds: rules.slow_seconds,
            max_file_bytes: rules.max_file_bytes,
            words: words.filter(|word| !word.is_empty()).collect(),
            welcome: rules.welcome.trim().to_owned(),
            banned: banned.collect::<Result<_, _>>()?,
            channels: named_channels(&rules.channels),
        };
        Ok(self.messenger()?.set_group_rules(group, rules).await?)
    }

    /// What was done to the group, newest first.
    pub(crate) async fn group_history(&self, group: &str) -> Result<Vec<LogEntryDto>, Code> {
        let group = parse_group(group)?;
        let messenger = self.messenger()?;
        messenger
            .read(move |store| {
                let found = store.group(&group)?.ok_or(StoreError::UnknownGroup)?;
                let names = Names::read(store, &found)?;
                let owner = store.owner();
                let history = store.group_history(&group)?.into_iter();
                let shown = history.map(|event| {
                    let (kind, who, name) = match event.deed {
                        Deed::Created => (DeedDto::Created, None, None),
                        Deed::Renamed(name) => (DeedDto::Renamed, None, Some(name)),
                        Deed::Added(who) => (DeedDto::Added, Some(who), None),
                        Deed::Removed(who) => (DeedDto::Removed, Some(who), None),
                        Deed::Appointed(who) => (DeedDto::Appointed, Some(who), None),
                        Deed::Dismissed(who) => (DeedDto::Dismissed, Some(who), None),
                        Deed::Left => (DeedDto::Left, None, None),
                        Deed::Rules => (DeedDto::Rules, None, None),
                    };
                    LogEntryDto {
                        by: names.of(event.author),
                        mine: event.author == owner,
                        at: event.at,
                        kind,
                        who: who.map(|who| names.of(who)),
                        name,
                    }
                });
                Ok(shown.collect())
            })
            .await
            .map_err(Into::into)
    }

    pub(crate) async fn edit_in_group(
        &self,
        group: &str,
        id: &str,
        text: String,
    ) -> Result<(), Code> {
        let (group, message) = (parse_group(group)?, parse_entry(id)?);
        Ok(self
            .messenger()?
            .edit_in_group(group, message, text)
            .await?)
    }

    pub(crate) async fn delete_in_group(&self, group: &str, id: &str) -> Result<(), Code> {
        let (group, message) = (parse_group(group)?, parse_entry(id)?);
        Ok(self.messenger()?.delete_in_group(group, message).await?)
    }

    pub(crate) async fn react_in_group(
        &self,
        group: &str,
        id: &str,
        reaction: Option<String>,
    ) -> Result<(), Code> {
        let (group, message) = (parse_group(group)?, parse_entry(id)?);
        let messenger = self.messenger()?;
        Ok(messenger.react_in_group(group, message, reaction).await?)
    }

    pub(crate) async fn mark_group_read(&self, group: &str, through: i64) -> Result<(), Code> {
        let (group, through) = (parse_group(group)?, Position::from_number(through));
        self.messenger()?.mark_group_read(group, through).await?;
        self.may_have_news();
        Ok(())
    }

    pub(crate) async fn request_group_file(
        &self,
        group: &str,
        message: &str,
        hash: &str,
    ) -> Result<(), Code> {
        let (group, message) = (parse_group(group)?, parse_entry(message)?);
        let messenger = self.messenger()?;
        Ok(messenger
            .request_group_file(group, message, parse_hash(hash)?)
            .await?)
    }

    pub(crate) async fn group_recipients(
        &self,
        group: &str,
        id: &str,
    ) -> Result<Vec<RecipientDto>, Code> {
        let (group, message) = (parse_group(group)?, parse_entry(id)?);
        let read = move |store: &Store| {
            let shown = store.group(&group)?.ok_or(StoreError::UnknownGroup)?;
            let names = Names::read(store, &shown)?;
            let recipients = store.group_recipients(&group, &message)?.into_iter();
            Ok(recipients
                .map(|(profile, received)| RecipientDto {
                    who: names.of(profile),
                    received,
                })
                .collect())
        };
        Ok(self.messenger()?.read(read).await?)
    }

    pub(crate) async fn group_gaps(&self, group: &str) -> Result<Vec<GapDto>, Code> {
        let id = parse_group(group)?;
        let messenger = self.messenger()?;
        let gaps = messenger.group_gaps(id).await?;
        let read = move |store: &Store| {
            let shown = store.group(&id)?.ok_or(StoreError::UnknownGroup)?;
            Names::read(store, &shown)
        };
        let names = messenger.read(read).await?;
        let gaps = gaps.into_iter();
        Ok(gaps
            .map(|gap| GapDto {
                who: names.of(gap.author),
                count: gap.count,
            })
            .collect())
    }

    /// Blocks or unblocks a member who is no contact.
    pub(crate) async fn set_member_blocked(&self, id: &str, blocked: bool) -> Result<(), Code> {
        let profile = parse_profile(id)?;
        let messenger = self.messenger()?;
        Ok(messenger.set_person_blocked(profile, blocked).await?)
    }
}

#[cfg(test)]
mod tests {
    use connect_core::identity::ProfileKey;
    use serde_json::{json, to_value};

    use super::*;

    #[test]
    fn a_group_has_the_shape_that_the_interface_expects() {
        let profile = ProfileKey::from_secret_bytes(&[1; 32]).public();
        let names = Names(HashMap::from([(profile, "Bob".to_owned())]));
        let id = profile.to_string();
        let who = json!({ "id": id, "name": "Bob" });
        assert_eq!(to_value(names.of(profile)).unwrap(), who);
        let member = MemberDto {
            who: names.of(profile),
            mine: false,
            role: RoleDto::Admin,
            joined: true,
            waiting: false,
            blocked: false,
            contact: true,
            split: false,
        };
        let shown_member = json!({
            "id": id, "name": "Bob", "mine": false, "role": "admin", "joined": true,
            "waiting": false, "blocked": false, "contact": true, "split": false,
        });
        let group = GroupDto {
            id: "01".into(),
            name: Some("Hiking".into()),
            standing: StandingDto::Joined,
            role: Some(RoleDto::Creator),
            invited_by: Vec::new(),
            members: vec![member],
            unread: 2,
            last: Some(LastInGroupDto {
                mine: false,
                author: names.of(profile),
                text: "Hi".into(),
                file_name: None,
                deleted: false,
                hidden: false,
                at: 7,
            }),
            added_at: 5,
            saved: false,
            pinned: None,
            rules: RulesDto::default(),
        };
        let expected = json!({
            "id": "01", "name": "Hiking", "standing": "joined", "role": "creator",
            "invitedBy": [], "members": [shown_member], "unread": 2,
            "last": {
                "mine": false, "author": who, "text": "Hi", "fileName": null,
                "deleted": false, "hidden": false, "at": 7,
            },
            "addedAt": 5, "saved": false, "pinned": null,
            "rules": { "slowSeconds": 0, "maxFileBytes": 0, "words": [], "welcome": "", "banned": [], "channels": [] },
        });
        assert_eq!(to_value(group).unwrap(), expected);
    }

    #[test]
    fn a_message_of_a_group_has_the_shape_that_the_interface_expects() {
        let author = || AuthorDto {
            id: "aa".into(),
            name: None,
        };
        let message = GroupMessageDto {
            mine: true,
            id: "01".into(),
            author: author(),
            position: 7,
            text: "text".into(),
            sent_at: 1,
            stored_at: 2,
            edited: false,
            deleted: false,
            hidden: false,
            withheld: None,
            channel: None,
            delivery: DeliveryDto::Delivered,
            received: 2,
            recipients: 4,
            reply_to: Some(GroupQuoteDto {
                mine: false,
                id: "02".into(),
                author: Some(author()),
                state: QuoteState::Known,
                text: "quote".into(),
                file_name: None,
                position: Some(3),
            }),
            reactions: vec![GroupReactionDto {
                mine: false,
                author: author(),
                reaction: "+".into(),
            }],
            files: Vec::new(),
            call: None,
        };
        let who = json!({ "id": "aa", "name": null });
        let expected = json!({
            "mine": true, "id": "01", "author": who, "position": 7, "text": "text",
            "sentAt": 1, "storedAt": 2, "edited": false, "deleted": false, "hidden": false, "withheld": null, "channel": null,
            "delivery": "delivered", "received": 2, "recipients": 4,
            "replyTo": {
                "mine": false, "id": "02", "author": who, "state": "known", "text": "quote",
                "fileName": null, "position": 3,
            },
            "reactions": [{ "mine": false, "author": who, "reaction": "+" }],
            "files": [], "call": null,
        });
        assert_eq!(to_value(message).unwrap(), expected);
    }
}
