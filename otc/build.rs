//! Links CoreAudio weakly on a Mac, as olang's build.rs does and for the
//! same reason: two of its functions, which olang's library names and otc
//! never calls, are only in macOS 14.2 and later, and otc runs on 11.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,CoreAudio");
    }
}
