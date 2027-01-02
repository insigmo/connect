//! What concerns the windows of a computer: the icon beside the clock, and a
//! window for one conversation. A phone has neither.

use serde::Deserialize;
use tauri::AppHandle;

use crate::error::{Code, Failure};

/// What the interface says about the icon. The texts are its own, so that they are in
/// its language.
#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrayState {
    /// Closing the window leaves the app running.
    pub(crate) close_to_tray: bool,
    pub(crate) unread: u64,
    pub(crate) tooltip: String,
    pub(crate) open: String,
    pub(crate) quit: String,
}

// Not async: such an icon is made on the thread that runs the windows.
#[cfg_attr(mobile, allow(unused_variables))]
#[tauri::command]
pub(crate) fn tray(handle: AppHandle, state: TrayState) {
    #[cfg(desktop)]
    crate::tray::show(&handle, &state);
}

/// Opens a conversation in a window of its own. A phone has only one window.
#[tauri::command]
pub(crate) async fn open_chat_window(
    app: AppHandle,
    talk: String,
    title: String,
) -> Result<(), Code> {
    #[cfg(desktop)]
    if crate::chat_window::is_talk(&talk) {
        return crate::chat_window::open(&app, &talk, &title).map_err(|_| Failure::Internal.into());
    }
    #[cfg(mobile)]
    drop((app, talk, title));
    Err(Failure::Internal.into())
}

/// For a call: the window becomes a small one above all others, or goes back. A
/// phone has no windows.
#[tauri::command]
pub(crate) async fn set_call_mini(app: AppHandle, on: bool) -> Result<(), Code> {
    #[cfg(desktop)]
    return crate::mini::set(&app, on).map_err(|_| Failure::Internal.into());
    #[cfg(mobile)]
    {
        drop((app, on));
        Ok(())
    }
}
