//! What encoder and decoder have in common.

use std::{
    ffi::c_void,
    mem::ManuallyDrop,
    ptr,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_NOTACCEPTING,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
            MF_MT_SUBTYPE, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
            MFMediaType_Video, MFT_ENUM_FLAG, MFT_ENUM_FLAG_SORTANDFILTER, MFT_OUTPUT_DATA_BUFFER,
            MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
            MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC,
            MFVideoFormat_NV12,
        },
        System::{
            Com::CoTaskMemFree,
            Threading::{
                AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority,
                THREAD_PRIORITY_HIGHEST,
            },
        },
    },
    core::{GUID, HSTRING, Result},
};

use crate::{
    CodecError, Decoder, Encoder, Graphics, Settings,
    picture::{number_of, test_picture},
    system::start_media,
};

/// A format of video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    /// HEVC.
    H265,
    /// AVC.
    H264,
}

impl Codec {
    pub(crate) fn format(self) -> GUID {
        match self {
            Self::H265 => MFVideoFormat_HEVC,
            Self::H264 => MFVideoFormat_H264,
        }
    }
}

/// Lets Windows prefer this thread, for sound or video that may not be late.
pub fn set_low_latency_thread(is_sound: bool) {
    let task = HSTRING::from(if is_sound { "Pro Audio" } else { "Playback" });
    let mut index = 0;
    unsafe {
        // The thread keeps it until it ends. Without the service of Windows for it an
        // ordinary high priority has to do.
        if AvSetMmThreadCharacteristicsW(&task, &raw mut index).is_err() {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
    }
}

/// The codecs of one kind for a format, the preferred one first.
pub(crate) fn find(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input: GUID,
    output: Option<GUID>,
) -> Result<Vec<IMFActivate>> {
    let kind = |subtype| MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let (input, output) = (kind(input), output.map(kind));
    let mut found: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0;
    unsafe {
        MFTEnumEx(
            category,
            MFT_ENUM_FLAG(flags.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
            Some(&raw const input),
            output.as_ref().map(ptr::from_ref),
            &raw mut found,
            &raw mut count,
        )?;
        Ok(take_activates(found, count))
    }
}

/// Takes over a list that Windows has allocated.
///
/// # Safety
///
/// `found` must point to `count` elements from the allocator of COM, or be null.
pub(crate) unsafe fn take_activates(
    found: *mut Option<IMFActivate>,
    count: u32,
) -> Vec<IMFActivate> {
    if found.is_null() {
        return Vec::new();
    }
    unsafe {
        let all = (0..count as usize).filter_map(|index| found.add(index).read());
        let all = all.collect();
        CoTaskMemFree(Some(found.cast::<c_void>()));
        all
    }
}

/// Two numbers in one attribute.
pub(crate) fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

#[allow(clippy::cast_possible_truncation, reason = "the lower half")]
pub(crate) fn halves(pair: u64) -> (u32, u32) {
    ((pair >> 32) as u32, pair as u32)
}

pub(crate) fn media_type(
    subtype: GUID,
    size: Option<(u32, u32)>,
    rate: Option<u32>,
) -> Result<IMFMediaType> {
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        if let Some((width, height)) = size {
            kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
        }
        if let Some(rate) = rate {
            kind.SetUINT64(&MF_MT_FRAME_RATE, pair(rate, 1))?;
        }
        Ok(kind)
    }
}

/// A sample with a copy of `data`.
pub(crate) fn sample(data: &[u8], time: i64) -> Result<IMFSample> {
    let sample = empty_sample(data.len())?;
    unsafe {
        let buffer = sample.GetBufferByIndex(0)?;
        let mut target = ptr::null_mut();
        buffer.Lock(&raw mut target, None, None)?;
        ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        buffer.Unlock()?;
        // It was allocated with this length.
        buffer.SetCurrentLength(u32::try_from(data.len()).unwrap_or(u32::MAX))?;
        sample.SetSampleTime(time)?;
    }
    Ok(sample)
}

fn empty_sample(len: usize) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(u32::try_from(len).unwrap_or(u32::MAX))?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }
}

/// Copies everything that a sample contains.
pub(crate) fn bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut source, mut len) = (ptr::null_mut(), 0);
        buffer.Lock(&raw mut source, None, Some(&raw mut len))?;
        let data = std::slice::from_raw_parts(source, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(data)
    }
}

/// Takes what the codec has ready. Errors are those of `ProcessOutput`.
pub(crate) fn output(transform: &IMFTransform) -> Result<Option<IMFSample>> {
    unsafe {
        let info = transform.GetOutputStreamInfo(0)?;
        let provides =
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
        let own = if info.dwFlags & provides.cast_unsigned() == 0 {
            Some(empty_sample(info.cbSize as usize)?)
        } else {
            None
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0;
        let result = transform.ProcessOutput(0, &mut buffers, &raw mut status);
        let [buffer] = buffers;
        let sample = ManuallyDrop::into_inner(buffer.pSample);
        drop(ManuallyDrop::into_inner(buffer.pEvents));
        result.map(|()| sample)
    }
}

pub(crate) fn wants_input(error: &windows::core::Error) -> bool {
    error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT
}

pub(crate) fn is_full(error: &windows::core::Error) -> bool {
    error.code() == MF_E_NOTACCEPTING
}

pub(crate) const PICTURES: GUID = MFVideoFormat_NV12;

/// The first bytes of the units of an encoded picture.
pub(crate) fn units(data: &[u8]) -> impl Iterator<Item = u8> {
    data.windows(4)
        .filter(|bytes| bytes[..3] == [0, 0, 1])
        .map(|bytes| bytes[3])
}

/// What this computer can do with a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ability {
    /// The format.
    pub codec: Codec,
    /// Lines of the best picture that it encodes and decodes at the same time.
    pub lines: u32,
    /// How many of them in a second.
    pub per_second: u32,
}

/// The formats that this computer both encodes and decodes, the best first.
///
/// Each one is tried with a few made-up pictures, because a codec that Windows lists
/// may still fail: the driver is too old, or the chip is switched off. That takes a
/// moment.
#[must_use]
pub fn codecs() -> Vec<Ability> {
    if start_media().is_err() {
        return Vec::new();
    }
    let all = [Codec::H265, Codec::H264].into_iter();
    all.filter_map(|codec| try_codec(codec).ok()).collect()
}

fn try_codec(codec: Codec) -> std::result::Result<Ability, CodecError> {
    const PICTURES: u32 = 12;
    // There are 16.7 ms for each at 60 per second, and twice that at 30. Some of it has
    // to be left for everything else.
    const FAST: Duration = Duration::from_millis(12);
    const USUAL: Duration = Duration::from_millis(24);

    let settings = Settings {
        codec,
        width: 1920,
        height: 1080,
        frame_rate: 60,
        bitrate: 6_000_000,
        max_keyframe_len: 200_000,
    };
    let graphics = Graphics::new().ok();
    let mut encoder = Encoder::new(settings)?;
    let mut decoder = Decoder::new(codec, graphics.as_ref())?;
    let (mut last, mut spent) = (None, Duration::ZERO);
    for number in 0..PICTURES {
        let picture = test_picture(1920, 1080, number);
        let start = Instant::now();
        for encoded in encoder.encode(&picture, start, false)? {
            if let Some(image) = decoder.decode(&encoded.data)?.pop() {
                last = Some(image);
            }
        }
        // The first ones wait until the chip has woken up.
        if number >= PICTURES / 2 {
            spent += start.elapsed();
        }
    }
    let seen = last.ok_or(CodecError::Stuck)?.to_picture()?;
    number_of(&seen).ok_or(CodecError::Stuck)?;
    let each = spent / (PICTURES / 2);
    let (lines, per_second) = match encoder.is_hardware() {
        true if each < FAST => (1080, 60),
        true if each < USUAL => (1080, 30),
        // The processor has other things to do as well.
        _ => (720, 30),
    };
    Ok(Ability {
        codec,
        lines,
        per_second,
    })
}
