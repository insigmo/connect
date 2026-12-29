//! The graphics chip, and pictures in its memory.

use std::sync::Arc;

use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
                D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
                ID3D11Texture2D,
            },
            Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
        },
        Media::MediaFoundation::{IMFDXGIDeviceManager, IMFSample, MFCreateDXGIDeviceManager},
    },
    core::{Error, Interface, Result},
};

use crate::{CodecError, picture::Picture, system::start_media};

/// The graphics chip that shows the desktop. Clones mean the same one.
#[derive(Clone)]
pub struct Graphics {
    pub(crate) device: ID3D11Device,
    pub(crate) context: ID3D11DeviceContext,
    pub(crate) manager: IMFDXGIDeviceManager,
}

impl Graphics {
    /// # Errors
    ///
    /// Fails without a graphics chip that handles video, for example on a server.
    pub fn new() -> std::result::Result<Self, CodecError> {
        start_media()?;
        let (mut device, mut context, mut manager, mut token) = (None, None, None, 0);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )?;
            MFCreateDXGIDeviceManager(&raw mut token, &raw mut manager)?;
        }
        let missing = || Error::from_hresult(E_FAIL);
        let device = device.ok_or_else(missing)?;
        let context = context.ok_or_else(missing)?;
        let manager = manager.ok_or_else(missing)?;
        unsafe {
            // Decoders use it on threads of their own.
            let _ = device
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            manager.ResetDevice(&device, token)?;
        }
        Ok(Self {
            device,
            context,
            manager,
        })
    }

    fn texture(&self, width: u32, height: u32, is_readable: bool) -> Result<ID3D11Texture2D> {
        let kind = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: if is_readable {
                D3D11_USAGE_STAGING
            } else {
                D3D11_USAGE_DEFAULT
            },
            BindFlags: if is_readable {
                0
            } else {
                D3D11_BIND_RENDER_TARGET.0.cast_unsigned()
            },
            CPUAccessFlags: if is_readable {
                D3D11_CPU_ACCESS_READ.0.cast_unsigned()
            } else {
                0
            },
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe {
            self.device
                .CreateTexture2D(&raw const kind, None, Some(&raw mut texture))?;
        }
        texture.ok_or_else(|| Error::from_hresult(E_FAIL))
    }

    /// Copies a picture into the chip. `known` is used again if it has the right size.
    #[allow(clippy::cast_possible_truncation, reason = "a picture is small")]
    pub(crate) fn upload(
        &self,
        picture: &Picture,
        known: Option<ID3D11Texture2D>,
    ) -> Result<ID3D11Texture2D> {
        let (width, height) = (picture.width() as u32, picture.height() as u32);
        let known = known.filter(|texture| size(texture) == (width, height));
        let texture = match known {
            Some(texture) => texture,
            None => self.texture(width, height, false)?,
        };
        unsafe {
            self.context.UpdateSubresource(
                &texture,
                0,
                None,
                picture.data().as_ptr().cast(),
                width,
                0,
            );
        }
        Ok(texture)
    }
}

impl std::fmt::Debug for Graphics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Graphics")
    }
}

pub(crate) fn size(texture: &ID3D11Texture2D) -> (u32, u32) {
    let mut kind = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&raw mut kind) };
    (kind.Width, kind.Height)
}

/// A decoded picture in the memory of the chip.
#[derive(Clone)]
#[allow(clippy::struct_field_names, reason = "it is one")]
pub struct Texture {
    pub(crate) graphics: Graphics,
    pub(crate) texture: ID3D11Texture2D,
    /// Decoders keep all their pictures in one object.
    pub(crate) index: u32,
    /// Of the visible part.
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// The decoder uses the memory again as soon as this is gone.
    pub(crate) _sample: IMFSample,
}

/// A picture to be shown.
#[derive(Clone)]
pub enum Image {
    /// In ordinary memory.
    Memory(Arc<Picture>),
    /// In the graphics chip.
    Texture(Texture),
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (width, height) = self.size();
        write!(f, "Image({width}x{height})")
    }
}

impl Image {
    /// Width and height.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, reason = "a picture is small")]
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Memory(picture) => (picture.width() as u32, picture.height() as u32),
            Self::Texture(texture) => (texture.width, texture.height),
        }
    }

    /// Copies the picture out of the chip. Slow, only for tests.
    ///
    /// # Errors
    ///
    /// Fails if the chip is gone.
    pub fn to_picture(&self) -> std::result::Result<Arc<Picture>, CodecError> {
        match self {
            Self::Memory(picture) => Ok(picture.clone()),
            Self::Texture(texture) => Ok(texture.read()?.into()),
        }
    }
}

impl Texture {
    fn read(&self) -> Result<Picture> {
        let (all_width, all_height) = size(&self.texture);
        let target = self.graphics.texture(all_width, all_height, true)?;
        let context = &self.graphics.context;
        unsafe {
            context.CopySubresourceRegion(&target, 0, 0, 0, 0, &self.texture, self.index, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&target, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))?;
            let (stride, rows) = (mapped.RowPitch as usize, all_height as usize);
            let data = std::slice::from_raw_parts(mapped.pData.cast(), stride * rows * 3 / 2);
            let picture = Picture::from_strided(
                self.width as usize,
                self.height as usize,
                data,
                stride,
                rows,
            );
            context.Unmap(&target, 0);
            picture.ok_or_else(|| Error::from_hresult(E_FAIL))
        }
    }
}
