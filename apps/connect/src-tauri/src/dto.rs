//! What the interface gets and sends. The other half of this contract is
//! `src/backend/types.ts`.
//!
//! Names and texts of other people pass through unchanged. The interface shows
//! them as text only.

use std::time::{SystemTime, UNIX_EPOCH};

use connect_core::{
    contact_request::{ContactRequest, RequestState},
    content_store::ContentHash,
    identity::ProfileId,
    invite::{Invite, InviteKind},
};
use connect_messenger::{
    CallEnd, CallId, CallPhase, CallSources, CallState, OfferState,
    call::media::{Stats, VideoTarget},
};
use connect_net::{PathKind, RelayState};
use connect_store::{
    CallOutcome, CallRecord, Contact, ContactState, FileState, FollowState, FollowedInvite,
    Message, MessageId, MessageRef, MessageStatus, PageStart, Position, Store, StoreError,
};
use serde::{Deserialize, Serialize};

use crate::{
    app::{
        groups::GroupDto,
        moving::{ArrivalDto, MoveDto},
        notice::{NoticeDto, NoticesDto},
    },
    error::{Code, Failure},
};

/// Longest part of an answered message that is shown, in characters.
const QUOTE_LEN: usize = 200;

/// Whole seconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0, |elapsed| elapsed.as_secs())
}

/// Lowercase hexadecimal.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a string cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Reads exactly `N` bytes.
pub(crate) fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    bytes_from_hex(text)?.try_into().ok()
}

/// Reads any number of bytes.
pub(crate) fn bytes_from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let pair = |start| u8::from_str_radix(&text[start..start + 2], 16).ok();
    (0..text.len()).step_by(2).map(pair).collect()
}

pub(crate) fn parse_profile(text: &str) -> Result<ProfileId, Code> {
    from_hex(text)
        .and_then(|bytes| ProfileId::from_bytes(bytes).ok())
        .ok_or(Code::UnknownContact)
}

pub(crate) fn parse_message(text: &str) -> Result<MessageId, Code> {
    from_hex(text)
        .map(MessageId::from_bytes)
        .ok_or(Code::UnknownMessage)
}

pub(crate) fn parse_call(text: &str) -> Result<CallId, Code> {
    from_hex(text)
        .map(CallId::from_bytes)
        .ok_or(Code::UnknownCall)
}

pub(crate) fn parse_hash(text: &str) -> Result<ContentHash, Code> {
    from_hex(text)
        .map(ContentHash::from_bytes)
        .ok_or(Code::FileUnavailable)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub(crate) enum Status {
    Starting,
    New,
    /// Nothing of the profile is shown before the password.
    Password,
    Ready {
        locked: bool,
    },
    Failed {
        code: Failure,
    },
}

/// Which servers are in use and how the contacts are reached now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts for the interface"
)]
pub(crate) struct NetworkReportDto {
    /// The addresses of the relays in use, none with the public ones.
    pub(crate) relays: Vec<String>,
    /// The public servers for development are in use.
    pub(crate) public: bool,
    /// The relays were named at the start, so the setting has no effect.
    pub(crate) fixed: bool,
    /// What the user has set, one address on each line.
    pub(crate) own: String,
    pub(crate) links: Vec<LinkDto>,
    /// The user wants to be found in the local network.
    pub(crate) local: bool,
    /// Whether contacts who have changed devices are looked for.
    pub(crate) moved: bool,
}

/// The path to one contact who is connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkDto {
    pub(crate) contact: String,
    /// The relay in between, nothing on a direct path.
    pub(crate) server: Option<String>,
    /// The round trip in milliseconds.
    pub(crate) delay: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum NetworkState {
    None,
    Connecting,
    Reachable,
    /// No relay answers.
    Unreachable,
    /// Something else answers in the place of a relay.
    Intercepted,
    /// The certificate of a relay is not valid at the time of this device.
    WrongClock,
}

impl NetworkState {
    /// Why no relay can be used.
    pub(crate) fn of_failure(state: Option<RelayState>) -> Self {
        match state {
            Some(RelayState::NotGenuine) => Self::Intercepted,
            Some(RelayState::WrongTime) => Self::WrongClock,
            _ => Self::Unreachable,
        }
    }

    pub(crate) fn is_problem(self) -> bool {
        matches!(
            self,
            Self::Unreachable | Self::Intercepted | Self::WrongClock
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum AppEvent {
    Status {
        status: Status,
    },
    People,
    Requests,
    Followed,
    Conversation {
        contact: String,
    },
    Presence {
        contact: String,
        online: bool,
    },
    /// The contact is writing. It comes again while they go on.
    Typing {
        contact: String,
    },
    Progress {
        contact: String,
        hash: String,
        received: u64,
        size: u64,
    },
    /// The list of groups.
    Groups,
    /// Messages, members or receipts in one group.
    Group {
        group: String,
    },
    GroupProgress {
        group: String,
        hash: String,
        received: u64,
        size: u64,
    },
    DeviceConflict {
        contact: String,
    },
    Unproven {
        contact: String,
    },
    Unreadable {
        contact: String,
    },
    StorageFailed,
    Network {
        network: NetworkState,
    },
    InviteOpened,
    FilesDropped {
        files: Vec<PickedFile>,
        /// The conversation of a window of its own, where this happens.
        window: Option<String>,
    },
    /// The user drags files over the window, or has stopped.
    #[cfg_attr(mobile, allow(dead_code, reason = "nothing is dragged on a phone"))]
    FilesOver {
        on: bool,
        /// The conversation of a window of its own, where this happens.
        window: Option<String>,
    },
    Call {
        call: CallDto,
    },
    /// A voice message is being recorded.
    Recording {
        millis: u64,
        /// How loud it is now, from 0 to 100.
        level: u8,
    },
    /// The recording has ended without the user. What was said can still be had.
    RecordingEnded,
    /// Bytes written or read.
    BackupProgress {
        done: u64,
        total: u64,
    },
    /// The move of the profile to another device.
    Move {
        state: Option<MoveDto>,
    },
    /// The arrival of a profile from another device.
    Arrival {
        state: Option<ArrivalDto>,
    },
    /// A phone shows the app or something else. Its page cannot tell by itself.
    Visible {
        on: bool,
    },
    /// Something new while nobody looks at the app.
    Notice {
        notice: NoticeDto,
    },
    /// The user has seen it, or it is no longer true.
    NoticeGone {
        talk: String,
    },
    /// Whether the app has to go on while nobody looks at it.
    Background {
        on: bool,
    },
    /// The user pressed a notice.
    #[cfg_attr(
        any(target_os = "windows", target_os = "linux"),
        allow(dead_code, reason = "a notice there cannot be pressed yet")
    )]
    TalkOpened,
}

/// What calls can do on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CallsDto {
    /// The app cannot use camera and sound of this system yet.
    Unavailable,
    /// Only for development: nothing is heard or seen.
    Imitated,
    /// The system has a call screen of its own above the interface.
    Native,
    Available,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct CallSourcesDto {
    pub(crate) muted: bool,
    pub(crate) camera: bool,
}

impl From<CallSources> for CallSourcesDto {
    fn from(sources: CallSources) -> Self {
        let CallSources { muted, camera } = sources;
        Self { muted, camera }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CallPhaseDto {
    Calling,
    Ringing,
    Incoming,
    Active,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CallEndDto {
    HungUp,
    HungUpByPeer,
    Declined,
    DeclinedByPeer,
    Busy,
    Cancelled,
    Missed,
    NoAnswer,
    Unreachable,
    Unsupported,
    ConnectionLost,
    Failed,
}

impl From<CallEnd> for CallEndDto {
    fn from(end: CallEnd) -> Self {
        match end {
            CallEnd::HungUp => Self::HungUp,
            CallEnd::HungUpByPeer => Self::HungUpByPeer,
            CallEnd::Declined => Self::Declined,
            CallEnd::DeclinedByPeer => Self::DeclinedByPeer,
            CallEnd::Busy => Self::Busy,
            CallEnd::Cancelled => Self::Cancelled,
            CallEnd::Missed => Self::Missed,
            CallEnd::NoAnswer => Self::NoAnswer,
            CallEnd::Unreachable => Self::Unreachable,
            CallEnd::Unsupported => Self::Unsupported,
            CallEnd::ConnectionLost => Self::ConnectionLost,
            CallEnd::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts for the interface"
)]
pub(crate) struct CallDto {
    pub(crate) id: String,
    pub(crate) contact: String,
    pub(crate) outgoing: bool,
    pub(crate) video: bool,
    pub(crate) phase: CallPhaseDto,
    /// Set once the phase is `ended`.
    pub(crate) end: Option<CallEndDto>,
    pub(crate) own: CallSourcesDto,
    pub(crate) peer: CallSourcesDto,
    /// Whether the devices can show each other pictures at all.
    pub(crate) can_video: bool,
    /// The owner keeps what is heard.
    pub(crate) recording: bool,
    /// The other person says that they do.
    pub(crate) peer_recording: bool,
    /// Their app can show that the owner records.
    pub(crate) can_record: bool,
    /// Whether the media go straight to the other device. Nothing while unknown.
    pub(crate) direct: Option<bool>,
    pub(crate) interrupted: bool,
    pub(crate) answered_at: Option<u64>,
}

impl From<CallState> for CallDto {
    fn from(call: CallState) -> Self {
        let (phase, end) = match call.phase {
            CallPhase::Calling => (CallPhaseDto::Calling, None),
            CallPhase::Ringing => (CallPhaseDto::Ringing, None),
            CallPhase::Incoming => (CallPhaseDto::Incoming, None),
            CallPhase::Active => (CallPhaseDto::Active, None),
            CallPhase::Ended(end) => (CallPhaseDto::Ended, Some(end.into())),
        };
        Self {
            id: hex(call.id.as_bytes()),
            contact: call.contact.to_string(),
            outgoing: call.outgoing,
            video: call.video,
            phase,
            end,
            own: call.own.into(),
            peer: call.peer.into(),
            recording: call.recording.own,
            peer_recording: call.recording.peer,
            can_record: call.recording.possible,
            can_video: call.codec.is_some(),
            direct: call.path.map(|path| path == PathKind::Direct),
            interrupted: call.interrupted,
            answered_at: call.answered_at,
        }
    }
}

/// Numbers for the call screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct CallQualityDto {
    /// Lines of the picture that this device sends, if it sends one.
    height: Option<u32>,
    /// Milliseconds there and back.
    delay: Option<u64>,
    /// Percent of what this device sent in the last seconds that got lost.
    loss: Option<u32>,
}

impl From<Stats> for CallQualityDto {
    fn from(stats: Stats) -> Self {
        let video = stats.encoder.and_then(|encoder| encoder.video);
        let millis = |time: std::time::Duration| u64::try_from(time.as_millis()).ok();
        Self {
            height: video.map(|VideoTarget { step, .. }| step.height()),
            delay: stats.rtt.and_then(millis),
            loss: (stats.datagrams_sent > 0).then(|| percent(stats.loss_sent)),
        }
    }
}

/// A share of one as a whole percent.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "between 0 and 100 after the clamp"
)]
fn percent(share: f64) -> u32 {
    (share * 100.0).round().clamp(0.0, 100.0) as u32
}

/// Which device of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeviceKindDto {
    Camera,
    Microphone,
    Speaker,
}

/// Why a device cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) enum DeviceProblemDto {
    Missing,
    Busy,
    Denied,
    /// The system does not answer. It is tried again.
    Stuck,
    /// The volume of a loudspeaker is zero.
    Silent,
    /// The camera works, but the link is too slow for its pictures.
    Paused,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct DeviceNameDto {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct CallDeviceDto {
    pub(crate) devices: Vec<DeviceNameDto>,
    /// Nothing while the system chooses.
    pub(crate) chosen: Option<String>,
    pub(crate) problem: Option<DeviceProblemDto>,
}

/// The devices for calls that the user can choose from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct CallDevicesDto {
    pub(crate) camera: CallDeviceDto,
    pub(crate) microphone: CallDeviceDto,
    pub(crate) speaker: CallDeviceDto,
    /// The contact sends no pictures at the moment. If their camera is on, the link is
    /// too slow.
    pub(crate) peer_paused: bool,
}

/// A call in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct CallRecordDto {
    pub(crate) video: bool,
    pub(crate) outcome: CallOutcomeDto,
    /// Seconds.
    pub(crate) duration: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CallOutcomeDto {
    Answered,
    Unanswered,
    Declined,
    Busy,
    Cancelled,
    Failed,
}

impl From<CallRecord> for CallRecordDto {
    fn from(record: CallRecord) -> Self {
        Self {
            video: record.video,
            outcome: match record.outcome {
                CallOutcome::Answered => CallOutcomeDto::Answered,
                CallOutcome::Unanswered => CallOutcomeDto::Unanswered,
                CallOutcome::Declined => CallOutcomeDto::Declined,
                CallOutcome::Busy => CallOutcomeDto::Busy,
                CallOutcome::Cancelled => CallOutcomeDto::Cancelled,
                CallOutcome::Failed => CallOutcomeDto::Failed,
            },
            duration: record.duration,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PickedFile {
    pub(crate) token: String,
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// The code of an offered file. It holds a secret, which is there to be shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileCodeDto {
    pub(crate) link: String,
    pub(crate) expires_at: Option<u64>,
}

/// What the file of somebody's code is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct IncomingFileDto {
    pub(crate) name: String,
    pub(crate) size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OfferStateDto {
    Waiting,
    Sending,
    Delivered,
    Gone,
}

impl From<OfferState> for OfferStateDto {
    fn from(state: OfferState) -> Self {
        match state {
            OfferState::Waiting => Self::Waiting,
            OfferState::Sending => Self::Sending,
            OfferState::Delivered => Self::Delivered,
            OfferState::Gone => Self::Gone,
        }
    }
}

/// A copy of a file that the user has saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SavedDto {
    /// Shows the copy in its folder. Phones have no such command.
    pub(crate) token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeliveryDto {
    Waiting,
    Delivered,
    Read,
}

impl From<MessageStatus> for DeliveryDto {
    fn from(status: MessageStatus) -> Self {
        match status {
            MessageStatus::Waiting => Self::Waiting,
            MessageStatus::Delivered => Self::Delivered,
            MessageStatus::Read => Self::Read,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastMessageDto {
    pub(crate) mine: bool,
    pub(crate) text: String,
    pub(crate) file_name: Option<String>,
    pub(crate) deleted: bool,
    delivery: DeliveryDto,
    pub(crate) call: Option<CallRecordDto>,
    at: u64,
}

#[cfg(test)]
impl LastMessageDto {
    /// A message of somebody else.
    pub(crate) fn for_test(text: &str) -> Self {
        Self {
            mine: false,
            text: text.into(),
            file_name: None,
            deleted: false,
            delivery: DeliveryDto::Delivered,
            call: None,
            at: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersonDto {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) blocked: bool,
    /// Whether they have proven the key that a quantum computer cannot forge.
    pub(crate) quantum_safe: bool,
    pub(crate) online: bool,
    /// When the person was last online, if this device has noticed it.
    pub(crate) seen_at: Option<u64>,
    pub(crate) unread: u64,
    pub(crate) added_at: u64,
    pub(crate) last: Option<LastMessageDto>,
    /// Names their picture for the webview, if they show one.
    pub(crate) photo: Option<String>,
    /// What they say about themselves, often nothing.
    pub(crate) about: String,
    /// The message that both sides see pinned.
    pub(crate) pinned: Option<QuoteDto>,
}

/// Names the picture of `owner`, a contact or `me`, in an address for the webview.
/// The mark makes another picture another address.
pub(crate) fn photo_id(owner: &str, mark: [u8; 8]) -> String {
    format!("photo-{owner}-{:016x}", u64::from_be_bytes(mark))
}

impl PersonDto {
    /// Whether the person is online, or was, is added later.
    fn read(store: &Store, contact: Contact) -> Result<Self, StoreError> {
        let last = store
            .messages(&contact.profile, PageStart::Newest, 1)?
            .pop();
        let last = last.map(|message| LastMessageDto {
            mine: message.reference.author == store.owner(),
            text: shortened(&message.content.text),
            file_name: first_file(&message),
            deleted: message.deleted,
            delivery: message.status.into(),
            call: message.call.map(Into::into),
            at: message.stored_at,
        });
        let photo = contact.photo;
        let pinned = store.pinned(&contact.profile)?;
        let pinned = pinned.map(|target| quote(store, &contact.profile, target));
        // One that is gone, or has not arrived yet, is not shown.
        let pinned = pinned
            .transpose()?
            .filter(|quote| quote.state == QuoteState::Known);
        Ok(Self {
            pinned,
            photo: photo.map(|mark| photo_id(&contact.profile.to_string(), mark)),
            about: contact.about.clone(),
            id: contact.profile.to_string(),
            name: contact.name,
            blocked: contact.state == ContactState::Blocked,
            quantum_safe: contact.quantum.is_some(),
            online: false,
            seen_at: None,
            unread: store.unread_count(&contact.profile)?,
            added_at: contact.added_at,
            last,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequestDto {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) received_at: u64,
    pub(crate) approved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum FollowStateDto {
    Asking,
    Refused,
    UnknownRelay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FollowedDto {
    pub(crate) id: String,
    pub(crate) name: Option<String>,
    pub(crate) state: FollowStateDto,
    pub(crate) followed_at: u64,
}

impl From<FollowedInvite> for FollowedDto {
    fn from(followed: FollowedInvite) -> Self {
        let id = followed.invite.issuer().to_string();
        Self {
            // The messenger uses the start of the id until it knows a name.
            name: Some(followed.name).filter(|name| !id.starts_with(name.as_str())),
            state: match followed.state {
                FollowState::Asking => FollowStateDto::Asking,
                FollowState::Refused => FollowStateDto::Refused,
                FollowState::UnknownRelay => FollowStateDto::UnknownRelay,
            },
            followed_at: followed.followed_at,
            id,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Overview {
    pub(crate) people: Vec<PersonDto>,
    pub(crate) requests: Vec<RequestDto>,
    pub(crate) followed: Vec<FollowedDto>,
    pub(crate) groups: Vec<GroupDto>,
}

impl Overview {
    pub(crate) fn read(store: &Store) -> Result<Self, StoreError> {
        let contacts = store.contacts()?;
        let requests = store.contact_requests()?;
        let is_open = |request: &&ContactRequest| match request.state() {
            RequestState::Waiting => true,
            // It becomes a contact when the person asks the next time.
            RequestState::Approved => contacts.iter().all(|c| c.profile != request.profile()),
            RequestState::Declined => false,
        };
        let requests = requests.requests().iter().filter(is_open);
        let requests = requests.map(|request| RequestDto {
            id: request.profile().to_string(),
            name: request.name().to_owned(),
            received_at: request.received_at(),
            approved: request.state() == RequestState::Approved,
        });
        let requests = requests.collect();
        let followed = store.followed_invites(now())?;
        Ok(Self {
            requests,
            followed: followed.into_iter().map(Into::into).collect(),
            groups: GroupDto::read_all(store)?,
            people: contacts
                .into_iter()
                .filter(|contact| contact.state != ContactState::Request)
                .map(|contact| PersonDto::read(store, contact))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// Names a message within one conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReferenceDto {
    pub(crate) mine: bool,
    pub(crate) id: String,
}

impl ReferenceDto {
    fn new(owner: ProfileId, reference: MessageRef) -> Self {
        Self {
            mine: reference.author == owner,
            id: hex(reference.id.as_bytes()),
        }
    }

    pub(crate) fn parse(&self, owner: ProfileId, contact: ProfileId) -> Result<MessageRef, Code> {
        Ok(MessageRef {
            author: if self.mine { owner } else { contact },
            id: parse_message(&self.id)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum QuoteState {
    Known,
    Deleted,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuoteDto {
    #[serde(flatten)]
    reference: ReferenceDto,
    state: QuoteState,
    text: String,
    file_name: Option<String>,
    position: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum FileStateDto {
    Present,
    Wanted,
    TooLarge,
    Unavailable,
}

impl From<FileState> for FileStateDto {
    fn from(state: FileState) -> Self {
        match state {
            FileState::Available => Self::Present,
            FileState::Waiting => Self::Wanted,
            FileState::TooLarge => Self::TooLarge,
            FileState::Failed => Self::Unavailable,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FileDto {
    pub(crate) hash: String,
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) state: FileStateDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ReactionDto {
    mine: bool,
    reaction: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageDto {
    #[serde(flatten)]
    pub(crate) reference: ReferenceDto,
    pub(crate) position: i64,
    pub(crate) text: String,
    pub(crate) sent_at: u64,
    pub(crate) stored_at: u64,
    pub(crate) edited: bool,
    pub(crate) deleted: bool,
    pub(crate) delivery: DeliveryDto,
    pub(crate) reply_to: Option<QuoteDto>,
    pub(crate) reactions: Vec<ReactionDto>,
    pub(crate) files: Vec<FileDto>,
    /// Set if this is a call and not a message.
    pub(crate) call: Option<CallRecordDto>,
}

impl MessageDto {
    pub(crate) fn read(store: &Store, message: Message) -> Result<Self, StoreError> {
        let owner = store.owner();
        let reply_to = match message.content.reply_to {
            Some(reference) => Some(quote(store, &message.contact, reference)?),
            None => None,
        };
        let files = message
            .content
            .attachments
            .into_iter()
            .zip(message.file_states);
        Ok(Self {
            reference: ReferenceDto::new(owner, message.reference),
            position: message.position.number(),
            text: message.content.text,
            sent_at: message.sent_at,
            stored_at: message.stored_at,
            edited: message.edited,
            deleted: message.deleted,
            delivery: message.status.into(),
            reply_to,
            reactions: message
                .reactions
                .into_iter()
                .map(|given| ReactionDto {
                    mine: given.author == owner,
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
            call: message.call.map(Into::into),
        })
    }
}

/// The start of an answered message.
fn quote(store: &Store, contact: &ProfileId, target: MessageRef) -> Result<QuoteDto, StoreError> {
    let reference = ReferenceDto::new(store.owner(), target);
    Ok(match store.message(contact, target)? {
        Some(message) => QuoteDto {
            reference,
            state: if message.deleted {
                QuoteState::Deleted
            } else {
                QuoteState::Known
            },
            text: shortened(&message.content.text),
            file_name: first_file(&message),
            position: Some(message.position.number()),
        },
        None => QuoteDto {
            reference,
            state: QuoteState::Unknown,
            text: String::new(),
            file_name: None,
            position: None,
        },
    })
}

fn first_file(message: &Message) -> Option<String> {
    let first = message.content.attachments.first();
    first.map(|file| file.file_name.clone())
}

pub(crate) fn shortened(text: &str) -> String {
    text.chars().take(QUOTE_LEN).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "from", rename_all = "camelCase")]
pub(crate) enum PageStartDto {
    Newest,
    Before { position: i64 },
    After { position: i64 },
}

impl From<PageStartDto> for PageStart {
    fn from(start: PageStartDto) -> Self {
        match start {
            PageStartDto::Newest => Self::Newest,
            PageStartDto::Before { position } => Self::Before(Position::from_number(position)),
            PageStartDto::After { position } => Self::After(Position::from_number(position)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FoundDto {
    pub(crate) contact: String,
    pub(crate) message: MessageDto,
}

impl FoundDto {
    pub(crate) fn read(store: &Store, message: Message) -> Result<Self, StoreError> {
        Ok(Self {
            contact: message.contact.to_string(),
            message: MessageDto::read(store, message)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftDto {
    pub(crate) text: String,
    pub(crate) files: Vec<String>,
    pub(crate) reply_to: Option<ReferenceDto>,
    /// It is to make no sound where it arrives.
    #[serde(default)]
    pub(crate) quiet: bool,
    /// Only in a group: the channel it is written in.
    #[serde(default)]
    pub(crate) channel: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum InviteKindDto {
    OneTime,
    Permanent,
}

impl From<InviteKind> for InviteKindDto {
    fn from(kind: InviteKind) -> Self {
        match kind {
            InviteKind::OneTime => Self::OneTime,
            InviteKind::Permanent => Self::Permanent,
        }
    }
}

impl From<InviteKindDto> for InviteKind {
    fn from(kind: InviteKindDto) -> Self {
        match kind {
            InviteKindDto::OneTime => Self::OneTime,
            InviteKindDto::Permanent => Self::Permanent,
        }
    }
}

/// The owner's invite. Its link holds a secret, which is there to be shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InviteDto {
    pub(crate) link: String,
    pub(crate) kind: InviteKindDto,
    pub(crate) expires_at: Option<u64>,
}

impl From<&Invite> for InviteDto {
    fn from(invite: &Invite) -> Self {
        Self {
            link: invite.to_link(),
            kind: invite.kind().into(),
            expires_at: invite.expires_at(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReadInviteDto {
    pub(crate) issuer: String,
    pub(crate) kind: InviteKindDto,
    pub(crate) expired: bool,
    pub(crate) known_as: Option<String>,
}

/// Which passwords are set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProtectionDto {
    pub(crate) password: bool,
    /// One that wipes the profile.
    pub(crate) panic: bool,
}

/// What contacts are told about the owner besides the messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrivacyDto {
    /// Which of their messages were read.
    pub(crate) read_receipts: bool,
    /// That the owner is writing.
    pub(crate) typing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SettingsDto {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) download_limit: u64,
    pub(crate) notices: NoticesDto,
    pub(crate) privacy: PrivacyDto,
    pub(crate) protection: ProtectionDto,
    pub(crate) version: &'static str,
    pub(crate) public_relays: bool,
    /// Names the picture of the owner for the webview, if they show one.
    pub(crate) photo: Option<String>,
    /// What the owner says about themselves.
    pub(crate) about: String,
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json, to_value};

    use super::*;

    #[test]
    fn hexadecimal_text_is_read_strictly() {
        assert_eq!(hex(&[0, 0xAB]), "00ab");
        assert_eq!(from_hex("00ab"), Some([0, 0xAB]));
        for bad in ["", "00a", "00abc", "0gab", "+0ab", "ёab"] {
            assert_eq!(from_hex::<2>(bad), None, "{bad}");
        }
    }

    #[test]
    fn events_and_states_have_the_shape_that_the_interface_expects() {
        let status = |status| to_value(status).unwrap();
        assert_eq!(status(Status::New), json!({ "phase": "new" }));
        let ready = json!({ "phase": "ready", "locked": true });
        assert_eq!(status(Status::Ready { locked: true }), ready);
        let code = Failure::KeysMissing;
        let failed = json!({ "phase": "failed", "code": "keysMissing" });
        assert_eq!(status(Status::Failed { code }), failed);

        let event = |event: AppEvent| to_value(event).unwrap();
        assert_eq!(
            event(AppEvent::StorageFailed),
            json!({ "type": "storageFailed" })
        );
        let network = NetworkState::Unreachable;
        let expected = json!({ "type": "network", "network": "unreachable" });
        assert_eq!(event(AppEvent::Network { network }), expected);
        let contact = "01".into();
        let expected = json!({ "type": "typing", "contact": "01" });
        assert_eq!(event(AppEvent::Typing { contact }), expected);
        let expected = json!({ "type": "filesOver", "on": true, "window": null });
        let over = AppEvent::FilesOver {
            on: true,
            window: None,
        };
        assert_eq!(event(over), expected);
        let (millis, level) = (1_240, 50);
        let expected = json!({ "type": "recording", "millis": 1240, "level": 50 });
        assert_eq!(event(AppEvent::Recording { millis, level }), expected);
        let expected = json!({ "type": "recordingEnded" });
        assert_eq!(event(AppEvent::RecordingEnded), expected);
        let status = Status::New;
        let expected = json!({ "type": "status", "status": { "phase": "new" } });
        assert_eq!(event(AppEvent::Status { status }), expected);
    }

    #[test]
    fn a_call_has_the_shape_that_the_interface_expects() {
        let sources = |muted, camera| CallSourcesDto { muted, camera };
        let call = CallDto {
            recording: false,
            peer_recording: false,
            can_record: false,
            id: "01".into(),
            contact: "02".into(),
            outgoing: true,
            video: true,
            phase: CallPhaseDto::Ended,
            end: Some(CallEndDto::HungUpByPeer),
            own: sources(false, true),
            peer: sources(true, false),
            can_video: true,
            direct: Some(false),
            interrupted: false,
            answered_at: Some(7),
        };
        let expected = json!({
            "type": "call",
            "call": {
                "id": "01", "contact": "02", "outgoing": true, "video": true, "phase": "ended",
                "end": "hungUpByPeer", "own": { "muted": false, "camera": true },
                "peer": { "muted": true, "camera": false }, "canVideo": true, "direct": false,
                "recording": false, "peerRecording": false, "canRecord": false,
                "interrupted": false, "answeredAt": 7,
            },
        });
        assert_eq!(to_value(AppEvent::Call { call }).unwrap(), expected);
        assert_eq!(to_value(CallsDto::Unavailable).unwrap(), "unavailable");
        let quality = CallQualityDto {
            height: Some(1080),
            delay: None,
            loss: Some(percent(0.031)),
        };
        let expected = json!({ "height": 1080, "delay": null, "loss": 3 });
        assert_eq!(to_value(quality).unwrap(), expected);
    }

    #[test]
    fn each_reason_for_a_missing_relay_has_its_own_state() {
        let cases = [
            (Some(RelayState::NoAnswer), "unreachable"),
            (Some(RelayState::NotGenuine), "intercepted"),
            (Some(RelayState::WrongTime), "wrongClock"),
        ];
        for (relay, expected) in cases {
            let state = NetworkState::of_failure(relay);
            assert!(state.is_problem());
            assert_eq!(to_value(state).unwrap(), expected);
        }
        assert!(!NetworkState::Reachable.is_problem() && !NetworkState::Connecting.is_problem());
    }

    #[test]
    fn a_message_has_the_shape_that_the_interface_expects() {
        let reference = ReferenceDto {
            mine: true,
            id: "01".into(),
        };
        let message = MessageDto {
            reference: reference.clone(),
            position: 7,
            text: "text".into(),
            sent_at: 1,
            stored_at: 2,
            edited: false,
            deleted: false,
            delivery: DeliveryDto::Waiting,
            reply_to: Some(QuoteDto {
                reference,
                state: QuoteState::Known,
                text: "quote".into(),
                file_name: None,
                position: Some(3),
            }),
            reactions: vec![ReactionDto {
                mine: false,
                reaction: "+".into(),
            }],
            files: vec![FileDto {
                hash: "h".into(),
                name: "n".into(),
                size: 5,
                state: FileStateDto::TooLarge,
            }],
            call: Some(CallRecordDto {
                video: true,
                outcome: CallOutcomeDto::Answered,
                duration: Some(9),
            }),
        };
        let expected = json!({
            "mine": true, "id": "01", "position": 7, "text": "text", "sentAt": 1, "storedAt": 2,
            "edited": false, "deleted": false, "delivery": "waiting",
            "replyTo": {
                "mine": true, "id": "01", "state": "known", "text": "quote",
                "fileName": null, "position": 3,
            },
            "reactions": [{ "mine": false, "reaction": "+" }],
            "files": [{ "hash": "h", "name": "n", "size": 5, "state": "tooLarge" }],
            "call": { "video": true, "outcome": "answered", "duration": 9 },
        });
        assert_eq!(to_value(message).unwrap(), expected);
    }

    #[test]
    fn what_the_interface_sends_is_understood() {
        let start: PageStartDto = from_value(json!({ "from": "newest" })).unwrap();
        assert_eq!(start, PageStartDto::Newest);
        let start: PageStartDto = from_value(json!({ "from": "before", "position": 5 })).unwrap();
        assert_eq!(
            PageStart::from(start),
            PageStart::Before(Position::from_number(5))
        );

        let draft =
            json!({ "text": "t", "files": ["f"], "replyTo": { "mine": false, "id": "02" } });
        let draft: DraftDto = from_value(draft).unwrap();
        let reply_to = ReferenceDto {
            mine: false,
            id: "02".into(),
        };
        assert_eq!(draft.reply_to, Some(reply_to));
        let kind: InviteKindDto = from_value(json!("oneTime")).unwrap();
        assert_eq!(kind, InviteKindDto::OneTime);
    }
}
