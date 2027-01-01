//! The icon beside the clock. A phone has no such place.

use serde::Deserialize;
use tauri::AppHandle;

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
