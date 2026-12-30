//! Cameras.

use std::{
    ptr,
    sync::Arc,
    time::{Duration, Instant},
};

use windows::{
    Win32::Media::MediaFoundation::{
        IMFActivate, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader,
        MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_NO_MORE_TYPES,
        MF_LOW_LATENCY, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE,
        MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MFCreateAttributes,
        MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFGetSystemTime,
        MFNominalRange_16_235, MFSampleExtension_DeviceReferenceSystemTime, MFVideoFormat_MJPG,
        MFVideoFormat_NV12, MFVideoFormat_YUY2, MFVideoTransferMatrix_BT709,
    },
    core::{GUID, Result as WindowsResult},
};

use crate::{
    DeviceError, DeviceName,
    codec::{PICTURES, bytes, halves, media_type, take_activates},
    picture::Picture,
    system::start_media,
};

#[allow(
    clippy::cast_sign_loss,
    reason = "a constant of Windows with all bits in use"
)]
const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn sources() -> WindowsResult<Vec<IMFActivate>> {
    start_media()?;
    unsafe {
        let mut wanted = None;
        MFCreateAttributes(&raw mut wanted, 1)?;
        let wanted = wanted.ok_or_else(windows::core::Error::empty)?;
        wanted.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let (mut found, mut count) = (ptr::null_mut(), 0);
        MFEnumDeviceSources(&wanted, &raw mut found, &raw mut count)?;
        Ok(take_activates(found, count))
    }
}

fn text(source: &IMFActivate, key: &GUID) -> String {
    let read = || unsafe {
        let mut text = vec![0; source.GetStringLength(key)? as usize + 1];
        source.GetString(key, &mut text, None)?;
        text.pop();
        Ok::<_, windows::core::Error>(String::from_utf16_lossy(&text))
    };
    read().unwrap_or_default()
}

fn id(source: &IMFActivate) -> String {
    text(
        source,
        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
    )
}

/// The cameras of this computer. Does not turn any of them on.
#[must_use]
pub fn list() -> Vec<DeviceName> {
    let sources = sources().unwrap_or_default();
    let name = |source: &IMFActivate| DeviceName {
        id: id(source),
        name: text(source, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
    };
    sources.iter().map(name).collect()
}

/// How a camera can deliver its pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Format {
    width: u32,
    height: u32,
    /// Pictures in 1000 seconds. Some cameras count 29.97 in a second.
    rate: u32,
    /// What it costs to unpack: nothing, a little, or a whole JPEG picture.
    cost: u8,
}

/// Picks the format for a picture of `lines` lines `per_second` times a second: first
/// enough lines, then enough pictures, then nothing that is not needed.
fn pick(formats: &[Format], lines: u32, per_second: u32) -> Option<usize> {
    let per_second = per_second * 1000;
    let score = |format: &Format| {
        let is_enough = format.height >= lines;
        // A little less than 30 or 60 is what is meant by it.
        let is_fast = format.rate * 100 >= per_second * 95;
        // Nearly every camera has 30 for its best picture. 60 is not worth a smaller
        // picture, but fewer than 25 look broken.
        let is_smooth = format.rate >= 24_000 || is_fast;
        (
            format.width >= format.height,
            is_smooth,
            if is_enough { lines } else { format.height },
            is_fast,
            if is_fast { 0 } else { format.rate },
            std::cmp::Reverse((format.height, format.cost, format.rate)),
            format.width,
        )
    };
    let usable = formats.iter().enumerate().filter(|(_, format)| {
        let is_even = format.width.is_multiple_of(2) && format.height.is_multiple_of(2);
        is_even && format.height > 0 && format.rate > 0
    });
    let best = usable.max_by_key(|(_, format)| score(format));
    best.map(|(index, _)| index)
}

/// A picture of a camera and when it was taken.
#[derive(Debug, Clone)]
pub struct Shot {
    /// In the size of the camera.
    pub picture: Arc<Picture>,
    /// By the camera, if it tells.
    pub captured: Instant,
}

/// A camera that is on until this is dropped.
pub struct Camera {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    size: (usize, usize),
    rate: u32,
    id: String,
    name: String,
}

impl Camera {
    /// Turns on the camera with this id, or the first one. Its light goes on.
    ///
    /// # Errors
    ///
    /// See [`DeviceError`].
    pub fn open(wanted: Option<&str>, lines: u32, per_second: u32) -> Result<Self, DeviceError> {
        let mut sources = sources()?.into_iter();
        let activate = match wanted {
            Some(wanted) => sources.find(|source| id(source) == wanted),
            None => sources.next(),
        };
        let activate = activate.ok_or(DeviceError::Missing)?;
        // From here on the camera has to be shut down in any case.
        let source = Source(unsafe { activate.ActivateObject()? });
        let (reader, size, rate) = prepare(&source.0, lines, per_second)?;
        Ok(Self {
            source: source.keep(),
            reader,
            size,
            rate,
            id: id(&activate),
            name: text(&activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
        })
    }

    /// Width and height of its pictures.
    #[must_use]
    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    /// Pictures per second, rounded.
    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The id by which it can be opened again.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// As Windows calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Waits for the next picture. The first one can take half a minute, and Windows has
    /// no limit for it.
    ///
    /// # Errors
    ///
    /// Afterwards the camera has to be opened again.
    pub fn shoot(&mut self) -> Result<Shot, DeviceError> {
        const FAILED: u32 =
            (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0).cast_unsigned();
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            unsafe {
                self.reader.ReadSample(
                    STREAM,
                    0,
                    None,
                    Some(&raw mut flags),
                    Some(&raw mut time),
                    Some(&raw mut sample),
                )?;
            }
            if flags & FAILED != 0 {
                return Err(DeviceError::Missing);
            }
            // It may say only that something has changed.
            let Some(sample) = sample else {
                continue;
            };
            self.size = size(&unsafe { self.reader.GetCurrentMediaType(STREAM)? })?;
            let (width, height) = self.size;
            let data = bytes(&sample)?;
            // Without gaps between the lines, but there may be more lines than visible.
            let rows = data.len() * 2 / 3 / width;
            let picture = Picture::from_strided(width, height, &data, width, rows);
            // A picture that was cut off on the way is not worth an error.
            if let Some(picture) = picture {
                return Ok(Shot {
                    picture: picture.into(),
                    captured: captured(&sample, time),
                });
            }
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // Its light goes out.
        let _ = unsafe { self.source.Shutdown() };
    }
}

impl std::fmt::Debug for Camera {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Camera")
            .field("size", &self.size)
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}

/// Turns the camera off if anything fails on the way.
struct Source(IMFMediaSource);

impl Source {
    fn keep(self) -> IMFMediaSource {
        let source = self.0.clone();
        std::mem::forget(self);
        source
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Shutdown() };
    }
}

fn size(kind: &IMFMediaType) -> WindowsResult<(usize, usize)> {
    let (width, height) = halves(unsafe { kind.GetUINT64(&MF_MT_FRAME_SIZE)? });
    Ok((width as usize, height as usize))
}

fn format(kind: &IMFMediaType) -> WindowsResult<Format> {
    unsafe {
        let (width, height) = halves(kind.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let (count, seconds) = halves(kind.GetUINT64(&MF_MT_FRAME_RATE)?);
        let rate = u64::from(count) * 1000 / u64::from(seconds.max(1));
        let subtype = kind.GetGUID(&MF_MT_SUBTYPE)?;
        Ok(Format {
            width,
            height,
            rate: u32::try_from(rate).unwrap_or(0),
            cost: match [MFVideoFormat_NV12, MFVideoFormat_YUY2, MFVideoFormat_MJPG]
                .iter()
                .position(|known| *known == subtype)
            {
                Some(0) => 0,
                Some(1) => 1,
                Some(2) => 2,
                _ => 3,
            },
        })
    }
}

type Prepared = (IMFSourceReader, (usize, usize), u32);

fn prepare(source: &IMFMediaSource, lines: u32, per_second: u32) -> WindowsResult<Prepared> {
    unsafe {
        let mut settings = None;
        MFCreateAttributes(&raw mut settings, 3)?;
        let settings = settings.ok_or_else(windows::core::Error::empty)?;
        // Unpacks and converts what the camera sends.
        settings.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        settings.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        settings.SetUINT32(&MF_LOW_LATENCY, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(source, &settings)?;

        let mut kinds = Vec::new();
        for index in 0.. {
            match reader.GetNativeMediaType(STREAM, index) {
                Ok(kind) => kinds.push(kind),
                Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
                Err(error) => return Err(error),
            }
        }
        // One without a size or a rate is not usable, but keeps its place.
        let none = Format {
            width: 0,
            height: 0,
            rate: 0,
            cost: 0,
        };
        let formats: Vec<Format> = kinds
            .iter()
            .map(|kind| format(kind).unwrap_or(none))
            .collect();
        let index = pick(&formats, lines, per_second).ok_or(MF_E_NO_MORE_TYPES)?;
        let chosen = formats[index];
        reader.SetCurrentMediaType(STREAM, None, &kinds[index])?;
        let pictures = media_type(PICTURES, Some((chosen.width, chosen.height)), None)?;
        pictures.SetUINT32(
            &MF_MT_YUV_MATRIX,
            MFVideoTransferMatrix_BT709.0.cast_unsigned(),
        )?;
        pictures.SetUINT32(
            &MF_MT_VIDEO_NOMINAL_RANGE,
            MFNominalRange_16_235.0.cast_unsigned(),
        )?;
        reader.SetCurrentMediaType(STREAM, None, &pictures)?;
        let size = size(&reader.GetCurrentMediaType(STREAM)?)?;
        Ok((reader, size, (chosen.rate + 500) / 1000))
    }
}

/// When the picture was taken: as the camera says, else the `time` of the sample, which
/// most cameras also count by the clock of Windows.
fn captured(sample: &IMFSample, time: i64) -> Instant {
    let at = unsafe { sample.GetUINT64(&MFSampleExtension_DeviceReferenceSystemTime) };
    let at = at.unwrap_or_else(|_| time.max(0).cast_unsigned());
    let system = unsafe { MFGetSystemTime() }.cast_unsigned();
    before(Instant::now(), system.saturating_sub(at))
}

/// The time so many units of 100 ns before `now`. Without a believable number: now.
fn before(now: Instant, age: u64) -> Instant {
    /// Pictures wait for so long while a camera is slow to begin.
    const MOST: Duration = Duration::from_mins(1);
    let age = Duration::from_nanos(age.saturating_mul(100));
    // More than that is another clock than ours.
    now.checked_sub(age).filter(|_| age < MOST).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formats(all: &[(u32, u32, u32, u8)]) -> Vec<Format> {
        let format = |&(width, height, rate, cost)| Format {
            width,
            height,
            rate,
            cost,
        };
        all.iter().map(format).collect()
    }

    #[test]
    fn a_usual_camera_gives_its_best_picture_smoothly() {
        // Uncompressed only a small picture is fast enough for USB 2.
        let usual = formats(&[
            (640, 480, 30_000, 1),
            (1280, 720, 10_000, 1),
            (1920, 1080, 5_000, 1),
            (1280, 720, 30_000, 2),
            (1920, 1080, 30_000, 2),
            (2560, 1440, 30_000, 2),
        ]);
        assert_eq!(pick(&usual, 1080, 60), Some(4));
        assert_eq!(pick(&usual, 1080, 30), Some(4));
        assert_eq!(pick(&usual, 720, 30), Some(3));
        assert_eq!(pick(&usual, 360, 30), Some(0));
    }

    #[test]
    fn a_fast_camera_is_used_at_its_speed() {
        let fast = formats(&[
            (1920, 1080, 29_970, 0),
            (1920, 1080, 59_940, 2),
            (1280, 720, 60_000, 0),
            (3840, 2160, 60_000, 2),
        ]);
        assert_eq!(pick(&fast, 1080, 60), Some(1));
        assert_eq!(pick(&fast, 1080, 30), Some(0));
    }

    #[test]
    fn a_poor_camera_is_better_than_none() {
        assert_eq!(pick(&formats(&[(640, 480, 15_000, 1)]), 1080, 60), Some(0));
        let small = formats(&[
            (320, 240, 30_000, 1),
            (640, 480, 30_000, 2),
            (480, 640, 30_000, 0),
        ]);
        assert_eq!(pick(&small, 1080, 60), Some(1));
        assert_eq!(
            pick(&formats(&[(641, 481, 30_000, 1), (0, 0, 0, 0)]), 1080, 60),
            None
        );
        assert_eq!(pick(&[], 1080, 60), None);
    }

    #[test]
    fn the_age_of_a_picture_is_believed_unless_it_is_absurd() {
        let now = Instant::now();
        let age = |units| now - before(now, units);
        assert_eq!(age(0), Duration::ZERO);
        assert_eq!(age(330_000), Duration::from_millis(33));
        // It waited while the camera was slow to begin.
        assert_eq!(age(30_000_000), Duration::from_secs(3));
        assert_eq!(age(u64::MAX), Duration::ZERO);
        assert_eq!(age(10_000_000 * 60 * 60), Duration::ZERO);
    }

    /// Turns the camera on. Only by hand, and only with the consent of its owner.
    #[test]
    #[ignore = "opens the real camera"]
    fn the_real_camera_gives_pictures() {
        let mut camera = Camera::open(None, 1080, 60).unwrap();
        let start = Instant::now();
        let ages: Vec<_> = (0..60)
            .map(|_| camera.shoot().unwrap().captured.elapsed())
            .collect();
        println!(
            "{camera:?}, 60 pictures in {:?}, last {:?} old",
            start.elapsed(),
            ages[59]
        );
    }
}
