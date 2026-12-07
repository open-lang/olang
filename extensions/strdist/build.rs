// The module is Zig: compile src/strdist.zig and link it in.
fn main() {
    olang_ext::zig::build("strdist", "src/strdist.zig");
}
