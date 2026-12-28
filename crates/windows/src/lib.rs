//! What a call needs from Windows: camera, video codecs, sound and a window for
//! video.
//!
//! The codecs are those of the graphics chip or of Windows itself, through Media
//! Foundation. This crate contains none. It knows nothing about calls either: the
//! application joins the parts and decides what to do about a [`DeviceError`].
//!
//! Every type here blocks the thread that uses it and belongs to that thread.
//!
//! # Nothing is opened by itself
//!
//! [`camera::list`] and [`sound::list`] only read names. A camera or a microphone is
//! used from [`Camera::open`](camera::Camera::open) or
//! [`Microphone::open`](sound::Microphone::open) until it is dropped.
//!
//! On other systems the crate is empty, except for [`picture`].

pub mod picture;

#[cfg(windows)]
pub mod camera;
#[cfg(windows)]
mod codec;
#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod encoder;
#[cfg(windows)]
mod error;
#[cfg(windows)]
mod graphics;
#[cfg(windows)]
pub mod sound;
#[cfg(windows)]
mod system;
#[cfg(windows)]
mod window;

#[cfg(windows)]
pub use codec::{Ability, Codec, codecs, set_low_latency_thread};
#[cfg(windows)]
pub use decoder::Decoder;
#[cfg(windows)]
pub use encoder::{Encoded, Encoder, Settings};
#[cfg(windows)]
pub use error::{CodecError, DeviceError};
#[cfg(windows)]
pub use graphics::{Graphics, Image};
#[cfg(windows)]
pub use window::{Painter, VideoWindow};

/// A device that the user can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceName {
    /// Stays the same while the device is plugged into the same place.
    pub id: String,
    /// As Windows calls it.
    pub name: String,
}
