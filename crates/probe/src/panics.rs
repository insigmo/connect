//! Explains panics that are part of normal operation on Android.
//!
//! Libraries below iroh ask the Android system through the app that they run in.
//! A command-line tool has no app, the question panics, and the library catches
//! that and goes on without the answer. The default report of such a panic looks
//! like a crash.

use std::{panic, sync::Once};

const NO_APP: &str = "android context was not initialized";

fn is_harmless(message: &str) -> bool {
    message.contains(NO_APP)
}

/// Replaces the report of the panics described above by one line, printed once.
/// All others are reported as usual.
pub fn explain_harmless_ones() {
    static EXPLAINED: Once = Once::new();
    let usual = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if info.payload_as_str().is_some_and(is_harmless) {
            EXPLAINED.call_once(|| {
                eprintln!("note: \"{NO_APP}\" is harmless: this tool runs without an Android app");
            });
        } else {
            usual(info);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_missing_app_is_harmless() {
        assert!(is_harmless("android context was not initialized"));
        assert!(!is_harmless("index out of bounds"));
        assert!(!is_harmless(""));
    }
}
