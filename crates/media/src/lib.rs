//! Transport logic of a call: everything between the encoders and the network.
//!
//! A [`Session`] is one side of a call between two devices. It splits encoded
//! frames into datagrams, protects them against loss, finds out how much the
//! link carries, tells the encoders what to produce, and puts the peer's frames
//! back together in time. It contains no codec, device, socket, thread or clock:
//! the caller passes in the time, frames and datagrams and takes out the results.
//! A group call uses one session per peer.
//!
//! # Loss
//!
//! Protection is sent in advance, because on a long path a retransmission comes
//! too late. An audio datagram repeats up to three earlier frames. A video frame
//! gets Reed-Solomon parity; their amount follows the measured loss and its
//! burstiness. Only up to a round trip of 100 ms, missing video is requested
//! again, which allows less parity there.
//!
//! # Rate
//!
//! The rate follows the queueing delay and the loss that depends on the rate.
//! Audio always leaves first. When the rate falls, video gets a lower bitrate,
//! then a smaller picture, then it is switched off.
//!
//! # Limits of this crate
//!
//! It proves nothing about sound or picture quality. [`SPEECH_DELIVERED`] and
//! [`FREEZE_MARGIN`] define what its tests measure.
//!
//! # Trust
//!
//! Datagrams must come from an authenticated connection; the session does not
//! encrypt. A peer can spoil its own call but neither cause a panic nor
//! unbounded memory use.

mod audio_in;
mod encoder;
mod fec;
mod feedback;
mod loss;
mod packet;
mod rate;
mod session;
mod stats;
mod time;
mod video_in;
mod video_out;

pub use audio_in::AudioPlayout;
pub use encoder::{EncoderTarget, VideoStep, VideoTarget};
pub use packet::{MAX_AUDIO_FRAME, MAX_DATAGRAM, MAX_VIDEO_FRAME, MIN_DATAGRAM, PacketError};
pub use session::{Config, Event, PACE, PathKind, PushError, Session};
pub use stats::{SPEECH_DELIVERED, Stats};
pub use video_in::{FREEZE_MARGIN, VideoFrame};
