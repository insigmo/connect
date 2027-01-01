//! The icon beside the clock of a computer: how many messages wait, and the way back to
//! a window that was closed.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicBool, Ordering},
};

use tauri::{
    AppHandle, Manager,
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

use crate::commands::tray::TrayState;

const ID: &str = "main";
const RED: [u8; 4] = [0xD9, 0x2C, 0x25, 0xFF];
const WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

/// The digits and the plus sign in dots, three wide and five high, a row in three bits.
const GLYPHS: [[u8; 5]; 11] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
    [0, 2, 7, 2, 0],
];
const PLUS: usize = 10;

#[derive(Default)]
pub(crate) struct Tray {
    /// Whether closing the window leaves the app running.
    keeps: AtomicBool,
}

impl Tray {
    pub(crate) fn keeps_running(&self) -> bool {
        self.keeps.load(Ordering::Relaxed)
    }
}

/// Makes the icon or brings it up to date.
pub(crate) fn show(handle: &AppHandle, state: &TrayState) {
    // A Linux desktop may lack the library for such icons, and loading it then panics.
    let shown = catch_unwind(AssertUnwindSafe(|| update(handle, state)));
    let shown = matches!(shown, Ok(Ok(())));
    // Without an icon a closed window could not be brought back.
    let keeps = shown && state.close_to_tray;
    handle.state::<Tray>().keeps.store(keeps, Ordering::Relaxed);
}

fn update(handle: &AppHandle, state: &TrayState) -> tauri::Result<()> {
    let open = MenuItem::with_id(handle, "open", &state.open, true, None::<&str>)?;
    let quit = MenuItem::with_id(handle, "quit", &state.quit, true, None::<&str>)?;
    let menu = Menu::with_items(handle, &[&open, &quit])?;
    let icon = match handle.tray_by_id(ID) {
        Some(icon) => {
            icon.set_menu(Some(menu))?;
            icon
        }
        None => create(handle, &menu)?,
    };
    icon.set_tooltip(Some(&state.tooltip))?;
    if let Some(plain) = handle.default_window_icon() {
        let (width, height) = (plain.width(), plain.height());
        let pixels = badged(plain.rgba(), width, height, state.unread);
        icon.set_icon(Some(Image::new_owned(pixels, width, height)))?;
    }
    Ok(())
}

fn create(handle: &AppHandle, menu: &Menu<tauri::Wry>) -> tauri::Result<TrayIcon> {
    TrayIconBuilder::with_id(ID)
        .menu(menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|handle, event| match event.id().as_ref() {
            "open" => crate::show_window(handle),
            "quit" => crate::close(handle),
            _ => {}
        })
        .on_tray_icon_event(|icon, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::show_window(icon.app_handle());
            }
        })
        .build(handle)
}

/// The icon with the number of unread messages on a red disc in its lower right corner.
fn badged(icon: &[u8], width: u32, height: u32, unread: u64) -> Vec<u8> {
    let mut pixels = icon.to_vec();
    if unread == 0 || width == 0 {
        return pixels;
    }
    let text: &[usize] = match usize::try_from(unread) {
        Ok(digit @ 1..=9) => &[digit],
        _ => &[9, PLUS],
    };
    let radius = width.min(height) * 11 / 32;
    let (centre_x, centre_y) = (width - radius - 1, height - radius - 1);
    // The size of one dot of a digit.
    let dot = (radius / 5).max(1);
    let columns = text.iter().map(|_| 4).sum::<u32>() - 1;
    let left = centre_x.saturating_sub(columns * dot / 2);
    let top = centre_y.saturating_sub(5 * dot / 2);
    let is_lit = |x: u32, y: u32| {
        let (Some(x), Some(y)) = (x.checked_sub(left), y.checked_sub(top)) else {
            return false;
        };
        let (column, row) = (x / dot, y / dot);
        let glyph = text.get((column / 4) as usize);
        let bits = glyph.and_then(|glyph| GLYPHS[*glyph].get(row as usize));
        column % 4 < 3 && bits.is_some_and(|bits| bits & (4 >> (column % 4)) != 0)
    };
    let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    for (pixel, (x, y)) in pixels.chunks_exact_mut(4).zip(places) {
        let (dx, dy) = (x.abs_diff(centre_x), y.abs_diff(centre_y));
        if dx * dx + dy * dy <= radius * radius {
            pixel.copy_from_slice(if is_lit(x, y) { &WHITE } else { &RED });
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: u32 = 32;

    fn icon() -> Vec<u8> {
        vec![0; (SIDE * SIDE * 4) as usize]
    }

    fn count(pixels: &[u8], colour: [u8; 4]) -> usize {
        pixels
            .chunks_exact(4)
            .filter(|pixel| *pixel == colour)
            .count()
    }

    #[test]
    fn nothing_unread_leaves_the_icon_as_it_is() {
        assert_eq!(badged(&icon(), SIDE, SIDE, 0), icon());
    }

    #[test]
    fn a_number_stands_in_the_lower_right_corner() {
        let shown = badged(&icon(), SIDE, SIDE, 3);
        assert!(count(&shown, RED) > 200);
        // The 3 has eleven dots of two by two pixels.
        assert_eq!(count(&shown, WHITE), 11 * 4);
        assert_eq!(shown[..4], [0; 4]);
    }

    #[test]
    fn more_than_nine_is_nine_and_a_plus() {
        let many = badged(&icon(), SIDE, SIDE, 12);
        assert_eq!(many, badged(&icon(), SIDE, SIDE, u64::MAX));
        // Twelve dots of the 9 and five of the plus sign.
        assert_eq!(count(&many, WHITE), (12 + 5) * 4);
    }

    #[test]
    fn a_tiny_icon_does_no_harm() {
        for side in 0..8 {
            let pixels = vec![0; (side * side * 4) as usize];
            assert_eq!(badged(&pixels, side, side, 42).len(), pixels.len());
        }
    }
}
