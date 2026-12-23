//! The allocator of a boxed binary: jemalloc in place of the system's.
//!
//! The runtime archive has jemalloc in it under names of its own
//! (`_rjem_malloc`), which nothing calls. A link hands `malloc` and its
//! family over to it, for everything in the process: the engine (whose
//! counting allocator calls the system's), the program's C, a project's
//! extensions, libc and what it loads. So no block is ever freed by an
//! allocator that did not make it.
//!
//! - Linux: `rt/jemalloc.c`, compiled with the program and linked in, has the
//!   definitions. Under a sanitizer it is empty.
//! - macOS: libraries there find `malloc` in libSystem whatever the binary
//!   defines. jemalloc registers a malloc zone instead when the binary
//!   starts, and the system's `free` asks each zone whether a block is its
//!   own. It works there but is slower than the system's allocator
//!   (DESIGN.md), so only `OLANG_AOT_JEMALLOC=1` links it.
//!
//! `OLANG_AOT_JEMALLOC=0` at build time keeps the system's allocator. Typed
//! programs always do.

use std::ffi::OsString;
use std::path::Path;

const DEFINITIONS: &str = include_str!("rt/jemalloc.c");

fn asked(answer: &str) -> bool {
    std::env::var("OLANG_AOT_JEMALLOC").as_deref() == Ok(answer)
}

/// The C that hands `malloc` over, for a boxed binary linked with
/// `runtime`: None where it keeps the system's allocator, or the runtime
/// was built without jemalloc.
pub(crate) fn definitions(runtime: &Path) -> Option<&'static str> {
    (cfg!(target_os = "linux") && !asked("0") && crate::leave_out::defines(runtime, "_rjem_malloc"))
        .then_some(DEFINITIONS)
}

/// The C flags for `definitions` in a program built with `flags`: one jump
/// each whatever the program is built with, and a debugger steps over them.
pub(crate) fn flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .cloned()
        .chain(["-O2", "-fno-builtin", "-g0"].map(String::from))
        .collect()
}

/// What the link is given ahead of the runtime, on macOS.
pub(crate) fn link_args() -> Option<OsString> {
    // the function that registers the zone runs at the start by itself,
    // once something makes the linker take it from the archive
    (cfg!(target_os = "macos") && asked("1")).then(|| "-Wl,-u,__rjem_je_zone_register".into())
}
