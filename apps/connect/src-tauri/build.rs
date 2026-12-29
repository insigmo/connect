//! Reads `tauri.conf.json` and the capabilities, and adds the icon on Windows.

fn main() {
    tauri_build::build();
    // Some editions of Windows have no Media Foundation. The app has to start there as
    // well, so it loads these libraries only when a call needs them.
    let target = |name| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        for library in ["mfplat", "mfreadwrite", "mf"] {
            println!("cargo::rustc-link-arg=/DELAYLOAD:{library}.dll");
        }
        println!("cargo::rustc-link-arg=delayimp.lib");
        // Programs that never use them have nothing to load later.
        println!("cargo::rustc-link-arg=/IGNORE:4199");
    }
}
