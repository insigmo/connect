//! Lets the tests start on a Windows without Media Foundation, like the program itself.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        for library in ["mfplat", "mfreadwrite", "mf"] {
            println!("cargo::rustc-link-arg=/DELAYLOAD:{library}.dll");
        }
        println!("cargo::rustc-link-arg=delayimp.lib");
        // Programs that never use them have nothing to load later.
        println!("cargo::rustc-link-arg=/IGNORE:4199");
    }
}
