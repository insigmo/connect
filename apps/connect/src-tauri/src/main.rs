//! The program for computers. Phones call [`connect_app_lib::run`] directly.

// Without this, Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    connect_app_lib::run();
}
