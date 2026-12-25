//! Explains a missing build setting. Without it the build fails in a
//! dependency anyway, but there the message is about OpenSSL.

const VARIABLE: &str = "LIBSQLITE3_FLAGS";
const PROVIDER: &str = "-DSQLCIPHER_CRYPTO_CUSTOM=aws_lc_sqlcipher_setup";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed={VARIABLE}");
    let flags = std::env::var(VARIABLE).unwrap_or_default();
    if !flags.split_whitespace().any(|flag| flag == PROVIDER) {
        println!(
            "cargo::error=connect-store cannot encrypt without {VARIABLE}. Run cargo inside the \
             repository, or set the variable to the value in .cargo/config.toml."
        );
    }
}
