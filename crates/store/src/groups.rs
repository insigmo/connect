//! Groups: signed chains of what the members do, and what they amount to.

mod board;
mod content;
mod files;
mod history;
mod log;
mod membership;
mod messages;
mod people;
mod rules;
mod sync;

pub use board::{
    BOARD_COLORS, BOARD_HEIGHT, BOARD_WIDTH, Drawn, MAX_STROKE_POINTS, MAX_STROKE_WIDTH, Stroke,
};
pub use content::{GroupContent, MAX_GROUP_VERSIONS};
pub(crate) use files::raise_limit as raise_file_limit;
pub use files::{GroupFileUse, WantedGroupFile};
pub use history::{Deed, GroupEvent};
pub use log::GroupSigner;
pub use membership::{Group, GroupMember, GroupStanding, OfferOutcome};
pub use messages::{GroupMessage, UnusedGroupFiles};
pub use people::SignedCard;
pub use rules::{
    GroupRules, MAX_BANNED, MAX_CHANNEL_LEN, MAX_CHANNELS, MAX_RULE_WORD_LEN, MAX_RULE_WORDS,
    MAX_SLOW_SECONDS, MAX_WELCOME_LEN, Withheld,
};
pub use sync::{Accepted, GroupItem, GroupLimits, GroupNews, Wanted, WantedEntries};
