// An olang with the strdist extension, written in Zig, installed beside
// the Rust ones: what `olang ext build` writes for a project that lists
// `{ zig = ... }`, by hand.
fn main() {
    let modules = vec![
        olang_ext_demo::module(),
        olang_image::module(),
        olang_strdist::module(),
        olang_ext_demo::zigdemo::module(),
    ];
    if let Err(e) = olang::ext::install(modules) {
        eprintln!("olang: {e}");
        std::process::exit(2);
    }
    olang::cli::main();
}
