//! The part of the window that shows video.
//!
//! Pictures go from the decoder to the screen inside the graphics chip. They would
//! have to be copied several times to get into the page of a webview.

use std::{mem::ManuallyDrop, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Direct3D11::{
                D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
                D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
                D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
                D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Texture2D,
                ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
                ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorOutputView,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
                    DXGI_RATIONAL, DXGI_SAMPLE_DESC,
                },
                DXGI_MWA_NO_ALT_ENTER, DXGI_MWA_NO_WINDOW_CHANGES, DXGI_PRESENT,
                DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
                DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter,
                IDXGIDevice, IDXGIFactory2, IDXGISwapChain1,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, HWND_TOP,
            RegisterClassW, SW_HIDE, SWP_ASYNCWINDOWPOS, SWP_HIDEWINDOW, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WNDCLASSW, WS_CHILD,
            WS_CLIPSIBLINGS, WS_DISABLED, WS_EX_NOPARENTNOTIFY,
        },
    },
    core::{Error, Interface, PCWSTR, Result, w},
};

use crate::{CodecError, Graphics, Image};

const CLASS: PCWSTR = w!("ConnectVideo");
/// `#15171A`, the dark background of the app.
const BACKGROUND: [f32; 4] = [0.082, 0.090, 0.102, 1.0];
/// Share of the width that the own picture gets, and its distance from the edges.
const OWN: i32 = 4;
const EDGE: i32 = 12;
/// Colours of HD video with limited brightness: the bits for the matrix of BT.709 and
/// for the range from 16 to 235.
const VIDEO_COLOURS: u32 = 1 << 2 | 1 << 4;

fn module() -> Result<HINSTANCE> {
    Ok(unsafe { GetModuleHandleW(None)? }.into())
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, first, second) }
}

fn register() -> Result<()> {
    static CLASS_IS_KNOWN: OnceLock<bool> = OnceLock::new();
    let module = module()?;
    let is_known = CLASS_IS_KNOWN.get_or_init(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: CLASS,
            ..Default::default()
        };
        unsafe { RegisterClassW(&raw const class) != 0 }
    });
    if *is_known {
        Ok(())
    } else {
        Err(Error::from_hresult(E_FAIL))
    }
}

/// An area above the page of a window. It takes neither clicks nor the keyboard.
///
/// Hidden until it gets a place. Windows removes it together with the window around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoWindow {
    /// The handle of the area. A number, because a pointer would bind it to a thread.
    handle: isize,
}

impl VideoWindow {
    /// Makes an area in the window with this handle. Only on the thread of that window.
    ///
    /// # Errors
    ///
    /// Fails if there is no such window.
    pub fn new(parent: isize) -> std::result::Result<Self, CodecError> {
        register()?;
        let window = unsafe {
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY,
                CLASS,
                None,
                WS_CHILD | WS_CLIPSIBLINGS | WS_DISABLED,
                0,
                0,
                16,
                16,
                Some(HWND(parent as *mut _)),
                None,
                Some(module()?),
                None,
            )?
        };
        Ok(Self {
            handle: window.0 as isize,
        })
    }

    fn window(self) -> HWND {
        HWND(self.handle as *mut _)
    }

    /// Moves it to a rectangle in pixels of the window around it, or hides it. From any
    /// thread.
    pub fn place(self, rectangle: Option<[i32; 4]>) {
        let flags = SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        let (flags, [x, y, width, height]) = match rectangle {
            Some(all) if all[2] > 0 && all[3] > 0 => (flags | SWP_SHOWWINDOW, all),
            _ => (flags | SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE, [0; 4]),
        };
        // It fails only if the window is gone.
        let _ = unsafe { SetWindowPos(self.window(), Some(HWND_TOP), x, y, width, height, flags) };
    }

    /// Removes it. Only on the thread on which it was made.
    pub fn close(self) {
        unsafe {
            let _ = ShowWindow(self.window(), SW_HIDE);
            let _ = DestroyWindow(self.window());
        }
    }

    fn size(self) -> (i32, i32) {
        let mut area = RECT::default();
        let _ = unsafe { GetClientRect(self.window(), &raw mut area) };
        (area.right, area.bottom)
    }
}

/// Turns pictures of one size into those of the screen.
struct Converter {
    from: (u32, u32),
    to: (i32, i32),
    kinds: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

/// Draws the pictures of a call in a [`VideoWindow`].
pub struct Painter {
    window: VideoWindow,
    graphics: Graphics,
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    chain: IDXGISwapChain1,
    size: (i32, i32),
    /// For the other person and for the own picture.
    converters: [Option<Converter>; 2],
    uploaded: [Option<ID3D11Texture2D>; 2],
}

impl Painter {
    /// # Errors
    ///
    /// Fails if the window or the graphics chip is gone.
    pub fn new(window: VideoWindow, graphics: &Graphics) -> std::result::Result<Self, CodecError> {
        let size = window.size();
        let kind = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0.max(1).cast_unsigned(),
            Height: size.1.max(1).cast_unsigned(),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        let chain = unsafe {
            let adapter: IDXGIAdapter = graphics.device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let chain = factory.CreateSwapChainForHwnd(
                &graphics.device,
                window.window(),
                &raw const kind,
                None,
                None,
            )?;
            factory.MakeWindowAssociation(
                window.window(),
                DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES,
            )?;
            chain
        };
        Ok(Self {
            window,
            graphics: graphics.clone(),
            video: graphics.device.cast()?,
            context: graphics.context.cast()?,
            chain,
            size,
            converters: [None, None],
            uploaded: [None, None],
        })
    }

    /// Shows the picture of the other person as large as possible, and the own one small
    /// in a corner. Alone, the own picture is large. Does nothing while hidden.
    ///
    /// # Errors
    ///
    /// Afterwards a new painter is needed.
    pub fn paint(
        &mut self,
        peer: Option<&Image>,
        own: Option<&Image>,
    ) -> std::result::Result<(), CodecError> {
        let size = self.window.size();
        if size.0 <= 0 || size.1 <= 0 {
            return Ok(());
        }
        if size != self.size {
            // Everything that belongs to the old size has to be gone by then.
            self.converters = [None, None];
            unsafe {
                self.graphics.context.ClearState();
                self.graphics.context.Flush();
                self.chain.ResizeBuffers(
                    0,
                    size.0.cast_unsigned(),
                    size.1.cast_unsigned(),
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
            self.size = size;
        }
        let screen: ID3D11Texture2D = unsafe { self.chain.GetBuffer(0)? };
        unsafe {
            let mut view = None;
            self.graphics
                .device
                .CreateRenderTargetView(&screen, None, Some(&raw mut view))?;
            if let Some(view) = view {
                self.graphics
                    .context
                    .ClearRenderTargetView(&view, &BACKGROUND);
            }
        }
        if let Some(image) = peer {
            self.draw(0, image, &screen, fit(image.size(), (0, 0, size.0, size.1)))?;
        }
        if let Some(image) = own {
            let area = if peer.is_some() {
                corner(image.size(), size)
            } else {
                fit(image.size(), (0, 0, size.0, size.1))
            };
            self.draw(1, image, &screen, area)?;
        }
        unsafe { self.chain.Present(0, DXGI_PRESENT(0)).ok()? };
        Ok(())
    }

    fn draw(
        &mut self,
        which: usize,
        image: &Image,
        screen: &ID3D11Texture2D,
        area: RECT,
    ) -> Result<()> {
        let (texture, index) = match image {
            Image::Texture(texture) => (texture.texture.clone(), texture.index),
            Image::Memory(picture) => {
                let known = self.uploaded[which].take();
                let texture = self.graphics.upload(picture, known)?;
                self.uploaded[which] = Some(texture.clone());
                (texture, 0)
            }
        };
        let from = image.size();
        let known = self.converters[which].take();
        let known = known.filter(|known| known.from == from && known.to == self.size);
        let converter = match known {
            Some(converter) => converter,
            None => self.converter(which, from)?,
        };
        let input = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: index,
                },
            },
        };
        let output = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let visible = RECT {
            left: 0,
            top: 0,
            right: from.0.cast_signed(),
            bottom: from.1.cast_signed(),
        };
        let (kinds, processor) = (&converter.kinds, &converter.processor);
        let (mut source, mut target) = (None, None::<ID3D11VideoProcessorOutputView>);
        unsafe {
            self.video.CreateVideoProcessorInputView(
                &texture,
                kinds,
                &raw const input,
                Some(&raw mut source),
            )?;
            self.video.CreateVideoProcessorOutputView(
                screen,
                kinds,
                &raw const output,
                Some(&raw mut target),
            )?;
            let target = target.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let area = Some(&raw const area);
            let context = &self.context;
            context.VideoProcessorSetStreamSourceRect(processor, 0, true, Some(&raw const visible));
            context.VideoProcessorSetStreamDestRect(processor, 0, true, area);
            // Outside of this it leaves everything as it is.
            context.VideoProcessorSetOutputTargetRect(processor, true, area);
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(source),
                ..Default::default()
            };
            let done =
                context.VideoProcessorBlt(processor, &target, 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            done?;
        }
        self.converters[which] = Some(converter);
        Ok(())
    }

    fn converter(&self, which: usize, from: (u32, u32)) -> Result<Converter> {
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: from.0,
            InputHeight: from.1,
            OutputFrameRate: rate,
            OutputWidth: self.size.0.cast_unsigned(),
            OutputHeight: self.size.1.cast_unsigned(),
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let kinds = self
                .video
                .CreateVideoProcessorEnumerator(&raw const content)?;
            let processor = self.video.CreateVideoProcessor(&kinds, 0)?;
            let (video, screen) = (
                D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: VIDEO_COLOURS,
                },
                D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 },
            );
            let context = &self.context;
            context.VideoProcessorSetStreamColorSpace(&processor, 0, &raw const video);
            context.VideoProcessorSetOutputColorSpace(&processor, &raw const screen);
            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // Drivers like to make video "better", which costs time.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            if which == 1
                && let Ok(context) = context.cast::<ID3D11VideoContext1>()
            {
                // People know themselves from the mirror.
                context.VideoProcessorSetStreamMirror(&processor, 0, true, true, false);
            }
            Ok(Converter {
                from,
                to: self.size,
                kinds,
                processor,
            })
        }
    }
}

impl std::fmt::Debug for Painter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Painter")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// The largest rectangle with the shape of the picture in an area, in its middle.
fn fit((width, height): (u32, u32), (x, y, most_width, most_height): (i32, i32, i32, i32)) -> RECT {
    let (width, height) = (i64::from(width.max(1)), i64::from(height.max(1)));
    let (all_width, all_height) = (i64::from(most_width), i64::from(most_height));
    let (fitted_width, fitted_height) = if all_width * height <= all_height * width {
        (all_width, all_width * height / width)
    } else {
        (all_height * width / height, all_height)
    };
    // Both are at most as large as the area.
    let side = |value: i64| i32::try_from(value).unwrap_or(0).max(1);
    let (fitted_width, fitted_height) = (side(fitted_width), side(fitted_height));
    let left = x + (most_width - fitted_width) / 2;
    let top = y + (most_height - fitted_height) / 2;
    RECT {
        left,
        top,
        right: left + fitted_width,
        bottom: top + fitted_height,
    }
}

/// Where the own picture is.
fn corner(picture: (u32, u32), (width, height): (i32, i32)) -> RECT {
    let (most_width, most_height) = ((width / OWN).max(1), (height / OWN).max(1));
    let small = fit(picture, (0, 0, most_width, most_height));
    let (own_width, own_height) = (small.right - small.left, small.bottom - small.top);
    let left = (width - own_width - EDGE).max(0);
    let top = (height - own_height - EDGE).max(0);
    RECT {
        left,
        top,
        right: left + own_width,
        bottom: top + own_height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sides(area: RECT) -> [i32; 4] {
        [area.left, area.top, area.right, area.bottom]
    }

    #[test]
    fn a_picture_keeps_its_shape() {
        assert_eq!(sides(fit((1920, 1080), (0, 0, 960, 540))), [0, 0, 960, 540]);
        assert_eq!(
            sides(fit((1920, 1080), (0, 0, 960, 1000))),
            [0, 230, 960, 770]
        );
        // A phone that is held upright.
        assert_eq!(
            sides(fit((1080, 1920), (0, 0, 1000, 960))),
            [230, 0, 770, 960]
        );
        assert_eq!(sides(fit((0, 0), (0, 0, 1, 1))), [0, 0, 1, 1]);
    }

    #[test]
    fn the_own_picture_is_small_and_in_the_corner() {
        assert_eq!(
            sides(corner((1920, 1080), (1280, 720))),
            [948, 528, 1268, 708]
        );
        assert_eq!(sides(corner((1920, 1080), (4, 4))), [0, 0, 1, 1]);
    }
}
