//! What the user hears about while they do not look at the app.

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
#[cfg(target_os = "android")]
use tauri::Manager;

use super::Shared;
#[cfg(target_os = "android")]
use crate::phone::Phone;
use crate::{app::notice::NoticesDto, error::Code};

/// What the system lets the app do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NoticeAccess {
    /// The user may see notices.
    pub(crate) allowed: bool,
    /// The system does not put the app to sleep to save power.
    pub(crate) awake: bool,
}

/// What the interface can ask the system for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WantedAccess {
    Allowed,
    Awake,
}

#[tauri::command]
pub(crate) async fn set_notices(app: Shared<'_>, notices: NoticesDto) -> Result<(), Code> {
    app.set_notices(notices).await
}

#[tauri::command]
pub(crate) fn take_opened_talk(app: Shared<'_>) -> Option<String> {
    app.take_opened_talk()
}

#[tauri::command]
pub(crate) async fn notice_access(handle: AppHandle) -> Result<NoticeAccess, Code> {
    #[cfg(target_os = "android")]
    {
        let phone = handle.state::<Phone>().inner().clone();
        phone.notice_access().await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = handle;
        Ok(NoticeAccess {
            allowed: true,
            awake: true,
        })
    }
}

/// Opens the question or the page of the system.
#[tauri::command]
pub(crate) async fn ask_notice_access(handle: AppHandle, wanted: WantedAccess) -> Result<(), Code> {
    #[cfg(target_os = "android")]
    {
        let phone = handle.state::<Phone>().inner().clone();
        phone.ask_notice_access(wanted == WantedAccess::Awake).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (handle, wanted);
        Ok(())
    }
}

/// Shows a notice of the system with texts of the interface, on a computer.
#[tauri::command]
pub(crate) async fn show_notice(
    handle: AppHandle,
    title: String,
    text: String,
) -> Result<(), Code> {
    #[cfg(desktop)]
    {
        use tauri_plugin_notification::NotificationExt;

        let notice = handle.notification().builder().title(title).body(text);
        notice
            .show()
            .map_err(|_| crate::error::Failure::Internal.into())
    }
    #[cfg(mobile)]
    {
        let _ = (handle, title, text);
        Ok(())
    }
}
