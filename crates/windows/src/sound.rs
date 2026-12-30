//! Microphones and loudspeakers: 48 kHz, one channel, 20 ms at a time.
//!
//! Windows converts between this and what the device does.

#![allow(
    clippy::cast_ptr_alignment,
    reason = "Windows gives memory for whole samples of 16 bits"
)]

use std::{
    collections::VecDeque,
    slice,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName},
        Foundation::{CloseHandle, HANDLE, PROPERTYKEY, WAIT_OBJECT_0},
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR,
                AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AudioCategory_Communications,
                AudioClientProperties, DEVICE_STATE_ACTIVE, EDataFlow,
                Endpoints::IAudioEndpointVolume, IAudioCaptureClient, IAudioClient2,
                IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
                WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eCommunications, eConsole, eRender,
            },
            MediaFoundation::MFGetSystemTime,
        },
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{BOOL, HSTRING, PWSTR, Result as WindowsResult},
};

use crate::{
    DeviceError, DeviceName,
    system::{start_com, start_media},
};

/// Samples in a second.
pub const RATE: u32 = 48_000;
/// Samples in 20 ms.
pub const FRAME: usize = 960;
/// A device that says nothing for so long is gone.
const PATIENCE: Duration = Duration::from_secs(2);
/// How often to look whether Windows prefers another device now.
const LOOK: Duration = Duration::from_secs(1);
/// Sound that waits in front of the loudspeaker when the next 20 ms are added, at first
/// and at most.
const LEAST_WAITING: u32 = RATE * 15 / 1000;
const MOST_WAITING: u32 = RATE * 60 / 1000;
/// The memory for that, in units of 100 ns.
const BUFFER: i64 = 100 * 10_000;

/// Whether sound goes in or out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Microphones.
    In,
    /// Loudspeakers.
    Out,
}

impl Direction {
    fn flow(self) -> EDataFlow {
        match self {
            Self::In => eCapture,
            Self::Out => eRender,
        }
    }
}

fn devices() -> WindowsResult<IMMDeviceEnumerator> {
    start_com();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn take_text(text: PWSTR) -> String {
    unsafe {
        let copy = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

fn id(device: &IMMDevice) -> WindowsResult<String> {
    Ok(take_text(unsafe { device.GetId()? }))
}

fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Option<String> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    let value = unsafe { store.GetValue(key) }.ok()?;
    Some(value.to_string())
}

fn name(device: &IMMDevice) -> String {
    property(device, &PKEY_Device_FriendlyName).unwrap_or_default()
}

/// How loud the user has set a device in Windows.
struct Volume(IAudioEndpointVolume);

impl Volume {
    fn of(device: &IMMDevice) -> Option<Self> {
        unsafe { device.Activate(CLSCTX_ALL, None) }.ok().map(Self)
    }

    fn is_zero(&self) -> bool {
        unsafe { self.0.GetMasterVolumeLevelScalar() }.is_ok_and(|volume| volume <= 0.0)
    }

    fn is_muted(&self) -> bool {
        unsafe { self.0.GetMute() }.is_ok_and(BOOL::as_bool)
    }
}

/// Whether sound for this loudspeaker is lost. A program such as NVIDIA Broadcast makes
/// a loudspeaker of its own, asks Windows to prefer it for talking, and does not pass
/// anything on while it is not set up. Its volume is zero then. A real device that was
/// turned down is what the user wants.
fn leads_nowhere(device: &IMMDevice) -> bool {
    let is_software = property(device, &PKEY_Device_EnumeratorName)
        .is_some_and(|by| by.eq_ignore_ascii_case("ROOT"));
    is_software && Volume::of(device).is_some_and(|volume| volume.is_zero())
}

/// The device that Windows prefers for talking. If sound would be lost there: the one
/// for everything else.
fn preferred(devices: &IMMDeviceEnumerator, direction: Direction) -> WindowsResult<IMMDevice> {
    let default = |role| unsafe { devices.GetDefaultAudioEndpoint(direction.flow(), role) };
    let device = default(eCommunications)?;
    if direction == Direction::Out
        && leads_nowhere(&device)
        && let Ok(other) = default(eConsole)
        && !leads_nowhere(&other)
    {
        return Ok(other);
    }
    Ok(device)
}

/// The devices that are plugged in. Does not use any of them.
#[must_use]
pub fn list(direction: Direction) -> Vec<DeviceName> {
    let list = || unsafe {
        let all = devices()?.EnumAudioEndpoints(direction.flow(), DEVICE_STATE_ACTIVE)?;
        let mut names = Vec::new();
        for index in 0..all.GetCount()? {
            let device = all.Item(index)?;
            names.push(DeviceName {
                id: id(&device)?,
                name: name(&device),
            });
        }
        Ok::<_, windows::core::Error>(names)
    };
    list().unwrap_or_default()
}

struct Event(HANDLE);

impl Event {
    /// Whether the device wanted something within the time.
    fn wait(&self, limit: Duration) -> bool {
        let limit = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
        unsafe { WaitForSingleObject(self.0, limit) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A device in use.
struct Stream {
    client: IAudioClient2,
    event: Event,
    /// Set if Windows chose the device.
    follows: Option<(IMMDeviceEnumerator, Direction)>,
    id: String,
    name: String,
    volume: Option<Volume>,
    looked: Instant,
}

impl Stream {
    fn open(direction: Direction, wanted: Option<&str>) -> Result<Self, DeviceError> {
        Self::begin(direction, wanted, false)
    }

    /// `listens`: takes what a loudspeaker plays instead of playing.
    fn begin(
        direction: Direction,
        wanted: Option<&str>,
        listens: bool,
    ) -> Result<Self, DeviceError> {
        let format = WAVEFORMATEX {
            wFormatTag: u16::try_from(WAVE_FORMAT_PCM).unwrap_or(1),
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // Its clock is needed.
        start_media()?;
        let devices = devices()?;
        unsafe {
            let device = match wanted {
                Some(id) => devices.GetDevice(&HSTRING::from(id)),
                None => preferred(&devices, direction),
            };
            // An id of a device that this computer has never seen is an invalid one.
            let device = device.map_err(|error| match DeviceError::from(error) {
                DeviceError::Failed(_) => DeviceError::Missing,
                error => error,
            })?;
            let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None)?;
            // Headsets switch to talking, and other programs become quieter if the user
            // has set that.
            let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if listens {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            } else {
                client.SetClientProperties(&AudioClientProperties {
                    cbSize: u32::try_from(size_of::<AudioClientProperties>()).unwrap_or(0),
                    eCategory: AudioCategory_Communications,
                    ..Default::default()
                })?;
            }
            // Some microphones keep it waiting for 20 s and longer.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                BUFFER,
                0,
                &raw const format,
                None,
            )?;
            let event = Event(CreateEventW(None, false, false, None)?);
            client.SetEventHandle(event.0)?;
            Ok(Self {
                client,
                event,
                id: id(&device)?,
                name: name(&device),
                volume: Volume::of(&device),
                follows: wanted.is_none().then_some((devices, direction)),
                looked: Instant::now(),
            })
        }
    }

    /// Notices when the user plugs in a headset or chooses another device.
    fn check(&mut self) -> Result<(), DeviceError> {
        if self.looked.elapsed() < LOOK {
            return Ok(());
        }
        self.looked = Instant::now();
        let Some((devices, direction)) = &self.follows else {
            return Ok(());
        };
        if id(&preferred(devices, *direction)?)? == self.id {
            Ok(())
        } else {
            Err(DeviceError::Changed)
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// A microphone that records until this is dropped.
pub struct Microphone {
    stream: Stream,
    capture: IAudioCaptureClient,
    recorded: VecDeque<i16>,
    /// When the last sample in `recorded` was recorded.
    until: Instant,
}

impl Microphone {
    /// Begins to record with the device with this id, or with the one that Windows
    /// prefers for talking.
    ///
    /// # Errors
    ///
    /// See [`DeviceError`].
    pub fn open(wanted: Option<&str>) -> Result<Self, DeviceError> {
        Self::begin(Stream::open(Direction::In, wanted)?)
    }

    fn begin(stream: Stream) -> Result<Self, DeviceError> {
        let capture = unsafe { stream.client.GetService()? };
        unsafe { stream.client.Start()? };
        Ok(Self {
            stream,
            capture,
            recorded: VecDeque::new(),
            until: Instant::now(),
        })
    }

    /// As Windows calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.stream.name
    }

    /// Waits for the next 20 ms. Returns when the first of them was recorded.
    ///
    /// # Errors
    ///
    /// Afterwards the microphone has to be opened again.
    pub fn read(&mut self, samples: &mut [i16; FRAME]) -> Result<Instant, DeviceError> {
        self.stream.check()?;
        let start = Instant::now();
        while self.recorded.len() < FRAME {
            self.stream.event.wait(Duration::from_millis(100));
            self.take()?;
            if start.elapsed() > PATIENCE {
                return Err(DeviceError::Missing);
            }
        }
        let length = duration(self.recorded.len());
        for (sample, recorded) in samples.iter_mut().zip(self.recorded.drain(..FRAME)) {
            *sample = recorded;
        }
        Ok(self.until.checked_sub(length).unwrap_or(self.until))
    }

    fn take(&mut self) -> WindowsResult<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut count, mut flags) = (std::ptr::null_mut(), 0, 0);
                let mut at = 0;
                self.capture.GetBuffer(
                    &raw mut data,
                    &raw mut count,
                    &raw mut flags,
                    None,
                    Some(&raw mut at),
                )?;
                let len = count as usize;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0.cast_unsigned() != 0 {
                    self.recorded.extend(std::iter::repeat_n(0, len));
                } else if len > 0 {
                    self.recorded
                        .extend(slice::from_raw_parts(data.cast::<i16>(), len));
                }
                self.capture.ReleaseBuffer(count)?;
                let now = Instant::now();
                let age = MFGetSystemTime().cast_unsigned().saturating_sub(at);
                let age = Duration::from_nanos(age.saturating_mul(100));
                let has_time = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0.cast_unsigned() == 0;
                // The time is that of the first sample.
                let until = now
                    .checked_sub(age)
                    .filter(|_| has_time && age < Duration::from_secs(1))
                    .map_or(now, |first| first + duration(len));
                self.until = until.min(now);
            }
        }
        // Nobody has asked for a while: what is so old is worthless.
        let extra = self.recorded.len().saturating_sub(FRAME * 10);
        self.recorded.drain(..extra);
        Ok(())
    }
}

/// Everything that a loudspeaker plays, also for other programs, until this is dropped.
/// There is nothing while nobody plays anything.
pub struct Playback(Microphone);

impl Playback {
    /// Begins to listen to the loudspeaker with this id.
    ///
    /// # Errors
    ///
    /// See [`DeviceError`].
    pub fn open(speaker: &str) -> Result<Self, DeviceError> {
        let stream = Stream::begin(Direction::Out, Some(speaker), true)?;
        Microphone::begin(stream).map(Self)
    }

    /// Waits a moment and adds what was played since the last time.
    ///
    /// # Errors
    ///
    /// Afterwards it has to be opened again.
    pub fn read(&mut self, samples: &mut Vec<i16>) -> Result<(), DeviceError> {
        self.0.stream.event.wait(Duration::from_millis(100));
        self.0.take()?;
        samples.extend(self.0.recorded.drain(..));
        Ok(())
    }
}

fn duration(samples: usize) -> Duration {
    Duration::from_micros(samples as u64 * 1_000_000 / u64::from(RATE))
}

/// A loudspeaker that plays until this is dropped.
pub struct Speaker {
    stream: Stream,
    render: IAudioRenderClient,
    size: u32,
    /// The next sound is added when less than this is left.
    waiting: u32,
    latency: Duration,
    is_running: bool,
}

impl Speaker {
    /// Prepares the device with this id, or the one that Windows prefers for talking.
    ///
    /// # Errors
    ///
    /// See [`DeviceError`].
    pub fn open(wanted: Option<&str>) -> Result<Self, DeviceError> {
        let stream = Stream::open(Direction::Out, wanted)?;
        unsafe {
            let render = stream.client.GetService()?;
            let latency = stream.client.GetStreamLatency().unwrap_or(0);
            Ok(Self {
                size: stream.client.GetBufferSize()?,
                render,
                waiting: LEAST_WAITING,
                latency: Duration::from_nanos(latency.max(0).cast_unsigned() * 100),
                is_running: false,
                stream,
            })
        }
    }

    /// The id by which it can be opened again.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.stream.id
    }

    /// As Windows calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.stream.name
    }

    /// Whether the user has turned it off or down to nothing in Windows.
    #[must_use]
    pub fn is_silent(&self) -> bool {
        let volume = self.stream.volume.as_ref();
        volume.is_some_and(|volume| volume.is_zero() || volume.is_muted())
    }

    /// Waits until the next 20 ms are needed. Ask for them only then, so that they are
    /// as new as possible.
    ///
    /// # Errors
    ///
    /// Afterwards the loudspeaker has to be opened again.
    pub fn wait(&mut self) -> Result<(), DeviceError> {
        self.stream.check()?;
        let start = Instant::now();
        while self.is_running && self.left()? > self.waiting {
            self.stream.event.wait(Duration::from_millis(100));
            if start.elapsed() > PATIENCE {
                return Err(DeviceError::Missing);
            }
        }
        Ok(())
    }

    /// Plays 20 ms. Returns how long it takes until they are heard.
    ///
    /// # Errors
    ///
    /// Afterwards the loudspeaker has to be opened again.
    pub fn play(&mut self, samples: &[i16; FRAME]) -> Result<Duration, DeviceError> {
        let left = self.left()?;
        if self.is_running && left == 0 {
            // It has run dry, so this computer needs more in advance.
            self.waiting = (self.waiting + RATE / 100).min(MOST_WAITING);
        }
        #[allow(clippy::cast_possible_truncation, reason = "20 ms")]
        let count = (FRAME as u32).min(self.size.saturating_sub(left));
        unsafe {
            let target = self.render.GetBuffer(count)?;
            let target = slice::from_raw_parts_mut(target.cast::<i16>(), count as usize);
            target.copy_from_slice(&samples[..count as usize]);
            self.render.ReleaseBuffer(count, 0)?;
            if !self.is_running {
                self.stream.client.Start()?;
                self.is_running = true;
            }
        }
        Ok(duration(left as usize) + self.latency)
    }

    fn left(&self) -> WindowsResult<u32> {
        unsafe { self.stream.client.GetCurrentPadding() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records. Only by hand, and only with the consent of the owner.
    #[test]
    #[ignore = "opens the real microphone"]
    fn the_real_microphone_records() {
        let mut microphone = Microphone::open(None).unwrap();
        let (start, mut samples) = (Instant::now(), [0; FRAME]);
        let ages = (0..100).map(|_| microphone.read(&mut samples).unwrap().elapsed());
        let most = ages.max();
        println!(
            "{}: 2 s of sound in {:?}, at most {most:?} old",
            microphone.name(),
            start.elapsed()
        );
    }

    /// Plays silence, which nobody hears.
    #[test]
    #[ignore = "opens the real loudspeaker"]
    fn the_real_loudspeaker_keeps_the_pace() {
        let mut speaker = Speaker::open(None).unwrap();
        let (start, mut delay) = (Instant::now(), Duration::ZERO);
        for _ in 0..100 {
            speaker.wait().unwrap();
            delay = speaker.play(&[0; FRAME]).unwrap();
        }
        println!(
            "{}, silent: {}: 2 s of sound in {:?}, {delay:?} until it is heard",
            speaker.name(),
            speaker.is_silent(),
            start.elapsed()
        );
    }

    /// Plays a tone that is hardly audible.
    #[test]
    #[ignore = "opens the real loudspeaker"]
    fn what_the_real_loudspeaker_plays_can_be_listened_to() {
        let mut speaker = Speaker::open(None).unwrap();
        let mut playback = Playback::open(speaker.id()).unwrap();
        let tone = std::array::from_fn(|n| if n / 48 % 2 == 0 { 100 } else { -100 });
        let mut heard = Vec::new();
        for _ in 0..50 {
            speaker.wait().unwrap();
            speaker.play(&tone).unwrap();
            playback.read(&mut heard).unwrap();
        }
        let loudest = heard.iter().map(|sample| sample.saturating_abs()).max();
        println!("{}: {} samples, {loudest:?}", speaker.name(), heard.len());
        assert!(heard.len() > FRAME * 30 && loudest > Some(20));
    }

    #[test]
    fn an_unknown_device_is_missing() {
        // Nothing with such a name exists, so nothing is opened.
        for result in [
            Microphone::open(Some("no such device")).err(),
            Speaker::open(Some("no such device")).err(),
            Playback::open("no such device").err(),
        ] {
            assert_eq!(result, Some(DeviceError::Missing));
        }
    }
}
