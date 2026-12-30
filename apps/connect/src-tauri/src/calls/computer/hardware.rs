//! The devices of a call: the real ones, and what a replacement has to do.

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use connect_windows::{
    CodecError, DeviceError, DeviceName, Graphics, Image, Painter, VideoWindow,
    camera::{self, Camera, Shot},
    sound::{self, Direction, Microphone, Playback, Speaker},
};

/// Samples in 20 ms.
pub(super) const SAMPLES: usize = sound::FRAME;

/// Which device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Camera,
    Microphone,
    Speaker,
}

/// A camera that is on until this is dropped.
pub(super) trait Pictures {
    /// Waits for the next picture.
    fn next(&mut self) -> Result<Shot, DeviceError>;
    /// Pictures per second.
    fn rate(&self) -> u32;
    fn name(&self) -> &str;
}

/// A microphone that records until this is dropped.
pub(super) trait Recorder {
    /// Waits for 20 ms of sound. Returns when they began.
    fn read(&mut self, samples: &mut [i16; SAMPLES]) -> Result<Instant, DeviceError>;
    fn name(&self) -> &str;
}

/// A loudspeaker that plays until this is dropped.
pub(super) trait Player {
    /// Waits until the next 20 ms are needed.
    fn wait(&mut self) -> Result<(), DeviceError>;
    /// Returns how long it takes until they are heard.
    fn play(&mut self, samples: &[i16; SAMPLES]) -> Result<Duration, DeviceError>;
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    /// Whether the user has turned it off or down to nothing.
    fn is_silent(&self) -> bool;
}

/// Listens to a loudspeaker until this is dropped.
pub(super) trait Ear {
    /// Waits a moment and adds what was played since the last time, by any program.
    fn read(&mut self, samples: &mut Vec<i16>) -> Result<(), DeviceError>;
}

/// Shows the pictures of a call.
pub(super) trait Display {
    fn show(&mut self, peer: Option<&Image>, own: Option<&Image>) -> Result<(), CodecError>;
}

/// Opens devices. `wanted` is the id of the one that the user has chosen; without it
/// Windows chooses. What it returns stays on the thread that asked.
pub(super) trait Hardware: Send + Sync {
    fn list(&self, kind: Kind) -> Vec<DeviceName>;
    fn camera(
        &self,
        wanted: Option<&str>,
        lines: u32,
        per_second: u32,
    ) -> Result<Box<dyn Pictures>, DeviceError>;
    fn microphone(&self, wanted: Option<&str>) -> Result<Box<dyn Recorder>, DeviceError>;
    fn speaker(&self, wanted: Option<&str>) -> Result<Box<dyn Player>, DeviceError>;
    /// `speaker` is the id of a loudspeaker.
    fn playback(&self, speaker: &str) -> Result<Box<dyn Ear>, DeviceError>;
    /// Without graphics pictures cannot be shown.
    fn display(&self, graphics: Option<&Graphics>) -> Box<dyn Display>;
}

impl Pictures for Camera {
    fn next(&mut self) -> Result<Shot, DeviceError> {
        Camera::shoot(self)
    }

    fn rate(&self) -> u32 {
        Camera::rate(self)
    }

    fn name(&self) -> &str {
        Camera::name(self)
    }
}

impl Recorder for Microphone {
    fn read(&mut self, samples: &mut [i16; SAMPLES]) -> Result<Instant, DeviceError> {
        Microphone::read(self, samples)
    }

    fn name(&self) -> &str {
        Microphone::name(self)
    }
}

impl Player for Speaker {
    fn wait(&mut self) -> Result<(), DeviceError> {
        Speaker::wait(self)
    }

    fn play(&mut self, samples: &[i16; SAMPLES]) -> Result<Duration, DeviceError> {
        Speaker::play(self, samples)
    }

    fn id(&self) -> &str {
        Speaker::id(self)
    }

    fn name(&self) -> &str {
        Speaker::name(self)
    }

    fn is_silent(&self) -> bool {
        Speaker::is_silent(self)
    }
}

impl Ear for Playback {
    fn read(&mut self, samples: &mut Vec<i16>) -> Result<(), DeviceError> {
        Playback::read(self, samples)
    }
}

/// The area for video in the window of the app, as soon as there is one.
#[derive(Clone, Default)]
pub(super) struct Area(Arc<Mutex<Option<VideoWindow>>>);

impl Area {
    pub(super) fn get(&self) -> Option<VideoWindow> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn set(&self, window: VideoWindow) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(window);
    }
}

/// Draws in the window of the app.
pub(super) struct WindowDisplay {
    area: Area,
    graphics: Option<Graphics>,
    painter: Option<Painter>,
}

impl WindowDisplay {
    pub(super) fn new(area: Area, graphics: Option<&Graphics>) -> Self {
        Self {
            area,
            graphics: graphics.cloned(),
            painter: None,
        }
    }
}

impl Display for WindowDisplay {
    fn show(&mut self, peer: Option<&Image>, own: Option<&Image>) -> Result<(), CodecError> {
        let (Some(window), Some(graphics)) = (self.area.get(), &self.graphics) else {
            return Ok(());
        };
        let mut painter = match self.painter.take() {
            Some(painter) => painter,
            None => Painter::new(window, graphics)?,
        };
        painter.paint(peer, own)?;
        // After an error the next one is made anew.
        self.painter = Some(painter);
        Ok(())
    }
}

/// The devices of this computer.
#[cfg_attr(feature = "test-devices", allow(dead_code))]
pub(super) struct Real {
    pub(super) area: Area,
}

impl Hardware for Real {
    fn list(&self, kind: Kind) -> Vec<DeviceName> {
        match kind {
            Kind::Camera => camera::list(),
            Kind::Microphone => sound::list(Direction::In),
            Kind::Speaker => sound::list(Direction::Out),
        }
    }

    fn camera(
        &self,
        wanted: Option<&str>,
        lines: u32,
        per_second: u32,
    ) -> Result<Box<dyn Pictures>, DeviceError> {
        Ok(Box::new(Camera::open(wanted, lines, per_second)?))
    }

    fn microphone(&self, wanted: Option<&str>) -> Result<Box<dyn Recorder>, DeviceError> {
        Ok(Box::new(Microphone::open(wanted)?))
    }

    fn speaker(&self, wanted: Option<&str>) -> Result<Box<dyn Player>, DeviceError> {
        Ok(Box::new(Speaker::open(wanted)?))
    }

    fn playback(&self, speaker: &str) -> Result<Box<dyn Ear>, DeviceError> {
        Ok(Box::new(Playback::open(speaker)?))
    }

    fn display(&self, graphics: Option<&Graphics>) -> Box<dyn Display> {
        Box::new(WindowDisplay::new(self.area.clone(), graphics))
    }
}
