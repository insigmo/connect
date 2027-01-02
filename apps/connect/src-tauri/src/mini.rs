//! The main window as a small one above all others, for a call. On computers.

use std::sync::{Mutex, PoisonError};

use tauri::{AppHandle, LogicalSize, Manager as _, PhysicalPosition, PhysicalSize};

/// How the window was before it became small, while it is.
#[derive(Default)]
pub(crate) struct Before(Mutex<Option<Place>>);

struct Place {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    maximized: bool,
}

/// Makes the window small and keeps it above the others, or puts it back.
pub(crate) fn set(handle: &AppHandle, on: bool) -> tauri::Result<()> {
    let Some(window) = handle.get_webview_window(crate::WINDOW) else {
        return Ok(());
    };
    let state = handle.state::<Before>();
    let mut before = state.0.lock().unwrap_or_else(PoisonError::into_inner);
    if on {
        if before.is_none() {
            let place = Place {
                position: window.outer_position()?,
                size: window.inner_size()?,
                maximized: window.is_maximized()?,
            };
            if place.maximized {
                window.unmaximize()?;
            }
            *before = Some(place);
            window.set_min_size(Some(LogicalSize::new(320.0, 420.0)))?;
            window.set_size(LogicalSize::new(360.0, 520.0))?;
        }
        window.set_always_on_top(true)
    } else if let Some(place) = before.take() {
        window.set_always_on_top(false)?;
        window.set_min_size(Some(LogicalSize::new(375.0, 480.0)))?;
        window.set_size(place.size)?;
        window.set_position(place.position)?;
        if place.maximized {
            window.maximize()?;
        }
        Ok(())
    } else {
        Ok(())
    }
}
