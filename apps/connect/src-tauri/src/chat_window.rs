//! A conversation in a window of its own, on computers.

use std::path::PathBuf;

use tauri::{
    AppHandle, Manager as _, WebviewUrl, WebviewWindowBuilder, webview::NewWindowResponse,
};

use crate::CHAT_WINDOW;

/// Where the windows keep what the webview stores, the same for all of them.
pub(crate) struct WebviewData(pub(crate) PathBuf);

/// Whether the text names a conversation: a contact, or `group:` and a group.
pub(crate) fn is_talk(talk: &str) -> bool {
    let id = talk.strip_prefix("group:").unwrap_or(talk);
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Opens the window of `talk`, which [`is_talk`] has accepted, or brings it to
/// the front.
pub(crate) fn open(handle: &AppHandle, talk: &str, title: &str) -> tauri::Result<()> {
    let label = format!("{CHAT_WINDOW}{talk}");
    if let Some(window) = handle.get_webview_window(&label) {
        window.unminimize()?;
        window.show()?;
        return window.set_focus();
    }
    let data = handle.state::<WebviewData>().0.clone();
    WebviewWindowBuilder::new(handle, label, WebviewUrl::default())
        // Nothing but an id gets into the script.
        .initialization_script(format!("window.connectTalk = '{talk}';"))
        .on_navigation(crate::is_own_page)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .title(title)
        .inner_size(480.0, 680.0)
        .min_inner_size(375.0, 480.0)
        .data_directory(data)
        .build()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_talk;

    #[test]
    fn only_an_id_names_a_conversation() {
        let id = "a1".repeat(32);
        assert!(is_talk(&id));
        assert!(is_talk(&format!("group:{id}")));
        assert!(!is_talk("group:"));
        assert!(!is_talk(&"'".repeat(64)));
        assert!(!is_talk(&format!("{id}'; alert(1); '")));
    }
}
