//! Groups: signed chains of what the members do, and what they amount to.

mod content;
mod files;
mod log;
mod membership;
mod messages;
mod people;
mod sync;

pub use content::{GroupContent, MAX_GROUP_VERSIONS};
pub(crate) use files::raise_limit as raise_file_limit;
pub use files::{GroupFileUse, WantedGroupFile};
pub use log::GroupSigner;
pub use membership::{Group, GroupMember, GroupStanding, OfferOutcome};
pub use messages::{GroupMessage, UnusedGroupFiles};
pub use people::SignedCard;
pub use sync::{Accepted, GroupItem, GroupLimits, GroupNews, Wanted, WantedEntries};
