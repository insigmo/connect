//! Encodes pictures.

use std::{
    collections::VecDeque,
    thread::sleep,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::S_FALSE,
        Media::MediaFoundation::{
            CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
            CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
            CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
            CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
            IMFMediaEventGenerator, IMFMediaType, IMFTransform, MEError, METransformHaveOutput,
            METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_STREAM_CHANGE,
            MF_EVENT_FLAG_NO_WAIT, MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_INTERLACE_MODE,
            MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO,
            MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES,
            MF_MT_YUV_MATRIX, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MFNominalRange_16_235,
            MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SYNCMFT,
            MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFVideoInterlace_Progressive,
            MFVideoPrimaries_BT709, MFVideoTransFunc_709, MFVideoTransferMatrix_BT709,
            eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
            eAVEncCommonRateControlMode_UnconstrainedVBR, eAVEncH264VProfile_High,
            eAVEncH265VProfile_Main_420_8,
        },
        System::Variant::VARIANT,
    },
    core::{GUID, Interface, Result as WindowsResult},
};

use crate::{
    Codec, CodecError,
    codec::{PICTURES, bytes, find, is_full, media_type, output, pair, sample, units, wants_input},
    picture::Picture,
    system::start_media,
};

/// An encoder that takes no picture for so long has failed.
const PATIENCE: Duration = Duration::from_millis(500);
/// Pause between two looks at an encoder that works on its own.
const LOOK: Duration = Duration::from_micros(500);
/// No call asks for more bits per second.
const MOST: u32 = 20_000_000;
/// In units of Windows, 100 ns.
const SECOND: u32 = 10_000_000;

/// Ways to divide the bits among the pictures. The first one suits a call best, but the
/// encoders of Intel then keep their first bitrate forever.
const CONSTANT: u32 = eAVEncCommonRateControlMode_CBR.0.cast_unsigned();
const LIMITED: u32 = eAVEncCommonRateControlMode_PeakConstrainedVBR
    .0
    .cast_unsigned();
const FREE: u32 = eAVEncCommonRateControlMode_UnconstrainedVBR
    .0
    .cast_unsigned();

/// What an encoder is made for. Another size or rate needs a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// The format.
    pub codec: Codec,
    /// Pixels in a line, an even number.
    pub width: u32,
    /// Lines, an even number.
    pub height: u32,
    /// Pictures per second.
    pub frame_rate: u32,
    /// Bits per second at the beginning.
    pub bitrate: u32,
    /// Bytes that a keyframe should not exceed. The encoder tries.
    pub max_keyframe_len: usize,
}

/// An encoded picture.
#[derive(Debug, Clone)]
pub struct Encoded {
    /// Units with start codes. A keyframe begins with the parameters for a decoder.
    pub data: Vec<u8>,
    /// It can be decoded without earlier ones.
    pub keyframe: bool,
    /// When the picture was captured, as given to the encoder.
    pub captured: Instant,
}

/// An encoder of the graphics chip. Only H.264 can also come from Windows itself:
/// for H.265 a processor would be too slow.
pub struct Encoder {
    transform: IMFTransform,
    api: ICodecAPI,
    /// Encoders of a chip work on their own and say when they want or have something.
    events: Option<IMFMediaEventGenerator>,
    settings: Settings,
    name: String,
    activate: IMFActivate,
    /// Pictures that the encoder is ready to take, and results that are ready.
    wanted: usize,
    ready: usize,
    /// When the first picture was captured.
    started: Option<Instant>,
    /// Time of a picture inside of the encoder, and when it was captured.
    waiting: VecDeque<(i64, Instant)>,
    last_time: i64,
}

impl Encoder {
    /// Finds an encoder that accepts the settings.
    ///
    /// # Errors
    ///
    /// [`CodecError::Missing`] if there is none at all, else what the last one said.
    pub fn new(settings: Settings) -> Result<Self, CodecError> {
        start_media()?;
        let format = Some(settings.codec.format());
        let mut found = find(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE,
            PICTURES,
            format,
        )?;
        if settings.codec == Codec::H264 {
            found.extend(find(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT,
                PICTURES,
                format,
            )?);
        }
        let mut problem = CodecError::Missing;
        for activate in &found {
            match Self::try_open(activate, settings) {
                Ok(encoder) => return Ok(encoder),
                Err(error) => problem = error.into(),
            }
        }
        Err(problem)
    }

    /// Opens an encoder in the first mode in which it can change the bitrate later.
    fn try_open(activate: &IMFActivate, settings: Settings) -> WindowsResult<Self> {
        let encoder = Self::open(activate, settings, CONSTANT)?;
        if !encoder.is_fixed() {
            return Ok(encoder);
        }
        // Windows gives the same encoder again unless this one is gone.
        drop(encoder);
        for mode in [LIMITED, FREE] {
            if let Ok(encoder) = Self::open(activate, settings, mode)
                && !encoder.is_fixed()
            {
                return Ok(encoder);
            }
        }
        // Then every change needs a new one.
        Self::open(activate, settings, CONSTANT)
    }

    fn open(activate: &IMFActivate, settings: Settings, mode: u32) -> WindowsResult<Self> {
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;
            // The one of Windows has no attributes, or not these.
            let attributes = transform.GetAttributes().ok();
            let is_async = attributes.as_ref().is_some_and(|attributes| {
                attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0
            });
            if let Some(attributes) = attributes {
                if is_async {
                    attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                }
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let events = if is_async {
                Some(transform.cast()?)
            } else {
                None
            };
            let encoder = Self {
                api: transform.cast()?,
                events,
                settings,
                name: name(activate),
                activate: activate.clone(),
                wanted: 0,
                ready: 0,
                started: None,
                waiting: VecDeque::new(),
                last_time: -1,
                transform,
            };
            encoder.configure(mode)?;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                encoder.transform.ProcessMessage(message, 0)?;
            }
            Ok(encoder)
        }
    }

    fn configure(&self, mode: u32) -> WindowsResult<()> {
        let Settings {
            codec,
            width,
            height,
            frame_rate,
            bitrate,
            ..
        } = self.settings;
        // Not every encoder knows each of these, and the call works without them.
        self.set(&CODECAPI_AVEncCommonRateControlMode, mode);
        self.set(&CODECAPI_AVLowLatencyMode, true);
        self.set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0_u32);
        // A keyframe comes only when the call asks for one.
        self.set(&CODECAPI_AVEncMPVGOPSize, frame_rate * 24 * 60 * 60);
        // These two stay as they are. The encoder of Intel stops working if they change
        // together with the bitrate.
        self.set(&CODECAPI_AVEncCommonMaxBitRate, MOST);
        self.set(&CODECAPI_AVEncCommonBufferSize, self.buffer_size());
        self.set(&CODECAPI_AVEncCommonMeanBitRate, bitrate);

        let size = Some((width, height));
        let encoded = media_type(codec.format(), size, Some(frame_rate))?;
        let pictures = media_type(PICTURES, size, Some(frame_rate))?;
        let profile = match codec {
            Codec::H265 => eAVEncH265VProfile_Main_420_8.0,
            Codec::H264 => eAVEncH264VProfile_High.0,
        };
        unsafe {
            encoded.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            encoded.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.cast_unsigned())?;
            describe(&encoded)?;
            describe(&pictures)?;
            self.transform.SetOutputType(0, &encoded, 0)?;
            self.transform.SetInputType(0, &pictures, 0)
        }
    }

    /// Bytes that may leave at once. A keyframe is larger than other pictures and has to
    /// fit.
    fn buffer_size(&self) -> u32 {
        u32::try_from(self.settings.max_keyframe_len).unwrap_or(u32::MAX)
    }

    fn set(&self, setting: &GUID, value: impl Into<VARIANT>) -> bool {
        unsafe { self.api.SetValue(setting, &value.into()) }.is_ok()
    }

    /// As the maker calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether a chip does the work.
    #[must_use]
    pub fn is_hardware(&self) -> bool {
        self.events.is_some()
    }

    /// What it was made for, with the present bitrate.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Changes the bitrate from the next picture on. `false` if the encoder goes on with
    /// the old one; for the new one another encoder is needed.
    pub fn set_bitrate(&mut self, bitrate: u32) -> bool {
        // The buffer was made for the first bitrate. The encoder of Intel stops working if
        // it holds less than a tenth of a second.
        let most = u64::from(self.buffer_size()) * 8 * 9;
        if u64::from(bitrate) > most {
            return false;
        }
        self.set(&CODECAPI_AVEncCommonMeanBitRate, bitrate);
        // Some say yes and go on as before.
        let now = unsafe { self.api.GetValue(&CODECAPI_AVEncCommonMeanBitRate) };
        let is_set = now.is_ok_and(|now| u32::try_from(&now) == Ok(bitrate));
        if is_set {
            self.settings.bitrate = bitrate;
        }
        is_set
    }

    /// Whether it refuses another bitrate while it works. Not every encoder answers.
    fn is_fixed(&self) -> bool {
        unsafe { self.api.IsModifiable(&CODECAPI_AVEncCommonMeanBitRate) == S_FALSE }
    }

    /// Encodes a picture of the size in the settings. Returns what is ready by then:
    /// usually this very picture, sometimes one from before.
    ///
    /// # Errors
    ///
    /// Afterwards a new encoder is needed.
    pub fn encode(
        &mut self,
        picture: &Picture,
        captured: Instant,
        keyframe: bool,
    ) -> Result<Vec<Encoded>, CodecError> {
        let start = Instant::now();
        let mut encoded = Vec::new();
        if self.events.is_some() {
            while self.wanted == 0 {
                self.look()?;
                self.take(&mut encoded)?;
                if self.wanted == 0 {
                    if start.elapsed() > PATIENCE {
                        return Err(CodecError::Stuck);
                    }
                    sleep(LOOK);
                }
            }
        }
        if keyframe {
            self.set(&CODECAPI_AVEncVideoForceKeyFrame, 1_u32);
        }
        // The time between two pictures decides how many bits they may have. It has to
        // grow, whatever the camera says.
        let time = captured
            .saturating_duration_since(*self.started.get_or_insert(captured))
            .as_micros()
            * 10;
        let time = i64::try_from(time).unwrap_or(i64::MAX - 1);
        let time = time.max(self.last_time + 1);
        self.last_time = time;
        let input = sample(picture.data(), time)?;
        unsafe {
            input.SetSampleDuration(i64::from(SECOND / self.settings.frame_rate))?;
            if let Err(error) = self.transform.ProcessInput(0, &input, 0) {
                if !is_full(&error) {
                    return Err(error.into());
                }
                self.take_now(&mut encoded)?;
                self.transform.ProcessInput(0, &input, 0)?;
            }
        }
        self.wanted = self.wanted.saturating_sub(1);
        self.waiting.push_back((time, captured));
        if self.events.is_none() {
            self.take_now(&mut encoded)?;
            return Ok(encoded);
        }
        // The next picture comes after this time.
        let limit = Duration::from_secs(1) / self.settings.frame_rate;
        while !self.waiting.is_empty() {
            self.look()?;
            self.take(&mut encoded)?;
            if self.waiting.is_empty() || start.elapsed() > limit {
                break;
            }
            sleep(LOOK);
        }
        Ok(encoded)
    }

    /// Notices what an encoder that works on its own has done.
    fn look(&mut self) -> WindowsResult<()> {
        let Some(events) = &self.events else {
            return Ok(());
        };
        loop {
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => event,
                Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(error) => return Err(error),
            };
            let kind = unsafe { event.GetType()? }.cast_signed();
            if kind == METransformNeedInput.0 {
                self.wanted += 1;
            } else if kind == METransformHaveOutput.0 {
                self.ready += 1;
            } else if kind == MEError.0 {
                unsafe { event.GetStatus()? }.ok()?;
            }
        }
    }

    fn take(&mut self, encoded: &mut Vec<Encoded>) -> WindowsResult<()> {
        while self.ready > 0 {
            self.ready -= 1;
            self.take_one(encoded)?;
        }
        Ok(())
    }

    fn take_now(&mut self, encoded: &mut Vec<Encoded>) -> WindowsResult<()> {
        loop {
            match self.take_one(encoded) {
                Ok(()) => {}
                Err(error) if wants_input(&error) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    fn take_one(&mut self, encoded: &mut Vec<Encoded>) -> WindowsResult<()> {
        let sample = match output(&self.transform) {
            Ok(Some(sample)) => sample,
            Ok(None) => return Ok(()),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                return unsafe {
                    let kind = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &kind, 0)
                };
            }
            Err(error) => return Err(error),
        };
        let time = unsafe { sample.GetSampleTime()? };
        // Without pictures out of order everything before has come out or never will.
        let mut captured = None;
        while let Some((_, at)) = self.waiting.pop_front_if(|(of, _)| *of <= time) {
            captured = Some(at);
        }
        let data = bytes(&sample)?;
        if data.is_empty() {
            return Ok(());
        }
        let keyframe = units(&data).any(|unit| is_keyframe(self.settings.codec, unit));
        let data = if keyframe {
            self.with_parameters(data)
        } else {
            data
        };
        encoded.push(Encoded {
            data,
            keyframe,
            captured: captured.unwrap_or_else(Instant::now),
        });
        Ok(())
    }

    /// The other side begins to decode at any keyframe, so each has to begin with the
    /// parameters.
    fn with_parameters(&self, data: Vec<u8>) -> Vec<u8> {
        let codec = self.settings.codec;
        if units(&data)
            .next()
            .is_some_and(|unit| is_beginning(codec, unit))
            && units(&data).any(|unit| is_parameters(codec, unit))
        {
            return data;
        }
        let header = unsafe { self.transform.GetOutputCurrentType(0) };
        let header = header.and_then(|kind| blob(&kind, &MF_MT_MPEG_SEQUENCE_HEADER));
        match header {
            Ok(mut header) => {
                header.extend_from_slice(&data);
                header
            }
            Err(_) => data,
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        for message in [
            MFT_MESSAGE_NOTIFY_END_OF_STREAM,
            MFT_MESSAGE_NOTIFY_END_STREAMING,
        ] {
            let _ = unsafe { self.transform.ProcessMessage(message, 0) };
        }
        // Otherwise the chip may keep one of its few places for encoders.
        let _ = unsafe { self.activate.ShutdownObject() };
    }
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder")
            .field("name", &self.name)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// Square pixels, whole pictures, and the colours of HD video.
fn describe(kind: &IMFMediaType) -> WindowsResult<()> {
    unsafe {
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        for (key, value) in [
            (MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
            (MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
            (MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
            (MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
            (MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
        ] {
            kind.SetUINT32(&key, value.cast_unsigned())?;
        }
    }
    Ok(())
}

fn blob(kind: &IMFMediaType, key: &GUID) -> WindowsResult<Vec<u8>> {
    unsafe {
        let mut data = vec![0; kind.GetBlobSize(key)? as usize];
        kind.GetBlob(key, &mut data, None)?;
        Ok(data)
    }
}

fn name(activate: &IMFActivate) -> String {
    let mut text = [0; 128];
    let mut len = 0;
    let key = &MFT_FRIENDLY_NAME_Attribute;
    let read = unsafe { activate.GetString(key, &mut text, Some(&raw mut len)) };
    match read {
        Ok(()) => String::from_utf16_lossy(&text[..len as usize]),
        Err(_) => String::new(),
    }
}

fn unit_type(codec: Codec, first: u8) -> u8 {
    match codec {
        Codec::H265 => first >> 1 & 0x3f,
        Codec::H264 => first & 0x1f,
    }
}

fn is_keyframe(codec: Codec, first: u8) -> bool {
    match codec {
        Codec::H265 => (16..=21).contains(&unit_type(codec, first)),
        Codec::H264 => unit_type(codec, first) == 5,
    }
}

fn is_parameters(codec: Codec, first: u8) -> bool {
    match codec {
        Codec::H265 => unit_type(codec, first) == 33,
        Codec::H264 => unit_type(codec, first) == 7,
    }
}

/// What a keyframe may begin with: a delimiter or parameters.
fn is_beginning(codec: Codec, first: u8) -> bool {
    match codec {
        Codec::H265 => matches!(unit_type(codec, first), 32 | 33 | 35),
        Codec::H264 => matches!(unit_type(codec, first), 7 | 9),
    }
}

#[cfg(test)]
mod tests;
