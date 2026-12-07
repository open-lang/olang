// With the `zig` feature, the zigdemo extension (zig/zigdemo.zig) is
// compiled and linked in.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_ZIG").is_some() {
        olang_ext::zig::build("zigdemo", "zig/zigdemo.zig");
    }
}
