//! Decodes pictures.

use std::time::Instant;

use windows::{
    Win32::{
        Foundation::E_FAIL,
        Media::MediaFoundation::{
            CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate, IMFDXGIBuffer, IMFMediaType,
            IMFSample, IMFTransform, MF_E_INVALIDMEDIATYPE, MF_E_NO_MORE_TYPES,
            MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
            MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE,
            MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFVideoArea,
        },
        System::Variant::VARIANT,
    },
    core::{Error, Interface, Result as WindowsResult},
};

use crate::{
    Codec, CodecError, Graphics, Image,
    codec::{PICTURES, bytes, find, halves, is_full, media_type, output, sample, wants_input},
    graphics::Texture,
    picture::Picture,
    system::start_media,
};

/// The size and position of the visible part of decoded pictures.
#[derive(Debug, Clone, Copy, Default)]
struct Layout {
    width: u32,
    height: u32,
    stride: u32,
    rows: u32,
}

/// The decoder of Windows, which uses the graphics chip if it can.
pub struct Decoder {
    transform: IMFTransform,
    codec: Codec,
    graphics: Option<Graphics>,
    layout: Layout,
    started: Instant,
}

impl Decoder {
    /// With `graphics` the pictures stay in the memory of the chip.
    ///
    /// # Errors
    ///
    /// [`CodecError::Missing`] if there is no decoder. For H.265 that is usual: Windows
    /// gets it from the maker of the computer or from its store.
    pub fn new(codec: Codec, graphics: Option<&Graphics>) -> Result<Self, CodecError> {
        start_media()?;
        let found = find(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT,
            codec.format(),
            Some(PICTURES),
        )?;
        let mut problem = CodecError::Missing;
        for activate in &found {
            match Self::open(activate, codec, graphics) {
                Ok(decoder) => return Ok(decoder),
                Err(error) => problem = error.into(),
            }
        }
        Err(problem)
    }

    fn open(
        activate: &IMFActivate,
        codec: Codec,
        graphics: Option<&Graphics>,
    ) -> WindowsResult<Self> {
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            }
            let mut can_share = false;
            if let Ok(attributes) = transform.GetAttributes() {
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
                can_share = attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0;
            }
            let graphics = graphics.filter(|graphics| {
                let manager = graphics.manager.as_raw() as usize;
                can_share
                    && transform
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager)
                        .is_ok()
            });
            // The real size is in the keyframes and changes during a call.
            let encoded = media_type(codec.format(), Some((1920, 1080)), None)?;
            transform.SetInputType(0, &encoded, 0)?;
            let mut decoder = Self {
                transform,
                codec,
                graphics: graphics.cloned(),
                layout: Layout::default(),
                started: Instant::now(),
            };
            decoder.agree()?;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                decoder.transform.ProcessMessage(message, 0)?;
            }
            Ok(decoder)
        }
    }

    /// The format that it was made for.
    #[must_use]
    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// Whether the pictures stay in the graphics chip.
    #[must_use]
    pub fn is_shared(&self) -> bool {
        self.graphics.is_some()
    }

    /// Settles the format of the decoded pictures.
    fn agree(&mut self) -> WindowsResult<()> {
        for index in 0.. {
            let kind = match unsafe { self.transform.GetOutputAvailableType(0, index) } {
                Ok(kind) => kind,
                Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
                Err(error) => return Err(error),
            };
            if unsafe { kind.GetGUID(&MF_MT_SUBTYPE)? } == PICTURES {
                unsafe { self.transform.SetOutputType(0, &kind, 0)? };
                self.layout = layout(&kind)?;
                return Ok(());
            }
        }
        Err(MF_E_INVALIDMEDIATYPE.into())
    }

    /// Decodes one picture. The first one has to be a keyframe. Returns what is ready:
    /// usually this very picture.
    ///
    /// # Errors
    ///
    /// Afterwards a new decoder and a keyframe are needed.
    pub fn decode(&mut self, data: &[u8]) -> Result<Vec<Image>, CodecError> {
        let time = i64::try_from(self.started.elapsed().as_micros() * 10).unwrap_or(i64::MAX);
        let input = sample(data, time)?;
        let mut images = Vec::new();
        if let Err(error) = unsafe { self.transform.ProcessInput(0, &input, 0) } {
            if !is_full(&error) {
                return Err(error.into());
            }
            self.take(&mut images)?;
            unsafe { self.transform.ProcessInput(0, &input, 0)? };
        }
        self.take(&mut images)?;
        Ok(images)
    }

    fn take(&mut self, images: &mut Vec<Image>) -> WindowsResult<()> {
        loop {
            match output(&self.transform) {
                Ok(Some(sample)) => images.push(self.image(&sample)?),
                Ok(None) => {}
                Err(error) if wants_input(&error) => return Ok(()),
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.agree()?,
                Err(error) => return Err(error),
            }
        }
    }

    fn image(&self, sample: &IMFSample) -> WindowsResult<Image> {
        let Layout {
            width,
            height,
            stride,
            rows,
        } = self.layout;
        if let Some(graphics) = &self.graphics {
            let buffer = unsafe { sample.GetBufferByIndex(0)? };
            if let Ok(buffer) = buffer.cast::<IMFDXGIBuffer>() {
                let mut texture = None;
                let index = unsafe {
                    buffer.GetResource(
                        &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D::IID,
                        (&raw mut texture).cast(),
                    )?;
                    buffer.GetSubresourceIndex()?
                };
                let texture = texture.ok_or_else(|| Error::from_hresult(E_FAIL))?;
                return Ok(Image::Texture(Texture {
                    graphics: graphics.clone(),
                    texture,
                    index,
                    width,
                    height,
                    _sample: sample.clone(),
                }));
            }
        }
        let data = bytes(sample)?;
        // Without gaps the lines are as long as the stride says or as the width.
        let (width, height) = (width as usize, height as usize);
        let picture = Picture::from_strided(width, height, &data, stride as usize, rows as usize);
        let picture = picture.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        Ok(Image::Memory(picture.into()))
    }
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("codec", &self.codec)
            .field("layout", &self.layout)
            .field("is_shared", &self.is_shared())
            .finish_non_exhaustive()
    }
}

fn layout(kind: &IMFMediaType) -> WindowsResult<Layout> {
    let (coded, rows) = halves(unsafe { kind.GetUINT64(&MF_MT_FRAME_SIZE)? });
    let stride = unsafe { kind.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.unwrap_or(coded);
    let mut area = MFVideoArea::default();
    let has_area = unsafe {
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
            .is_ok()
    };
    let side = |visible: i32, all: u32| match u32::try_from(visible) {
        Ok(visible) if has_area && visible > 0 && visible <= all => visible & !1,
        _ => all & !1,
    };
    Ok(Layout {
        width: side(area.Area.cx, coded),
        height: side(area.Area.cy, rows),
        stride,
        rows,
    })
}
