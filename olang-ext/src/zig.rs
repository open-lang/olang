//! Building a Zig extension, from a crate's `build.rs`.
//!
//! A Zig extension reaches olang as a small Rust crate: its `build.rs`
//! compiles the Zig to a static library with [`build`], and its
//! `lib.rs` turns the library's entry point into a [`Module`](crate::Module)
//! with [`zig_module!`](crate::zig_module). `olang ext build` writes that
//! crate for a `{ zig = "..." }` entry in olang.toml; a Zig extension
//! published on crates.io is the same crate written by hand:
//!
//! ```toml
//! [dependencies]
//! olang-ext = "1.2"
//! [build-dependencies]
//! olang-ext = "1.2"
//! ```
//!
//! ```ignore
//! // build.rs
//! fn main() {
//!     olang_ext::zig::build("strdist", "strdist.zig");
//! }
//! // src/lib.rs
//! olang_ext::zig_module!(strdist);
//! ```
//!
//! The Zig code gets `olang_ext.zig` (this olang-ext's copy, so the two
//! sides always agree) as the module `olang_ext`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Compile the Zig extension whose root file is `root` (relative to the
/// crate) and link it into the crate; `name` is the olang module's name,
/// as the Zig code exports it. Ends the build with a message that says
/// what to do when Zig is missing, is the wrong version, or fails.
pub fn build(name: &str, root: impl AsRef<Path>) {
    if let Err(e) = try_build(name, root.as_ref()) {
        // cargo shows a build script's stderr; a panic would bury it
        eprintln!("\nerror: {e}\n");
        std::process::exit(1);
    }
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key)
        .map_err(|_| format!("{key} is not set: olang_ext::zig::build runs in a build.rs"))
}

/// `zig`: `OLANG_ZIG` or `ZIG` when set, else the one on PATH.
pub fn zig_command() -> String {
    for key in ["OLANG_ZIG", "ZIG"] {
        if let Ok(z) = std::env::var(key)
            && !z.trim().is_empty()
        {
            return z;
        }
    }
    "zig".into()
}

/// The version of `zig`, when it runs and is one `olang_ext.zig` is
/// written for; Err says what to do.
pub fn check_zig() -> Result<String, String> {
    let zig = zig_command();
    let out = Command::new(&zig).arg("version").output().map_err(|e| {
        format!(
            "a Zig extension needs Zig {}, and `{zig}` could not be run ({e}): install it from https://ziglang.org/download/ or set OLANG_ZIG",
            crate::c::ZIG_VERSION
        )
    })?;
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let wanted = crate::c::ZIG_VERSION;
    let same = version == wanted || version.starts_with(&format!("{wanted}."));
    if !same {
        return Err(format!(
            "a Zig extension needs Zig {wanted}.x, and `{zig}` is {version}: install {wanted} from https://ziglang.org/download/ or point OLANG_ZIG at it"
        ));
    }
    Ok(version)
}

/// Zig's name for a Rust target triple.
pub fn zig_target(rust: &str) -> Result<String, String> {
    let (arch, rest) = rust
        .split_once('-')
        .ok_or_else(|| format!("{rust} is not a target triple"))?;
    let arch = match arch {
        "x86_64" | "aarch64" | "riscv64gc" | "i686" | "arm" | "armv7" => {
            arch.replace("riscv64gc", "riscv64").replace("i686", "x86")
        }
        "arm64" => "aarch64".into(),
        _ => return Err(format!("Zig extensions do not build for {rust} yet")),
    };
    let os = if rest.contains("apple-darwin") {
        "macos"
    } else if rest.contains("linux-musl") {
        "linux-musl"
    } else if rest.contains("linux-gnu") {
        "linux-gnu"
    } else if rest.contains("windows-msvc") {
        "windows-msvc"
    } else if rest.contains("windows-gnu") {
        "windows-gnu"
    } else if rest.contains("freebsd") {
        "freebsd"
    } else {
        return Err(format!("Zig extensions do not build for {rust} yet"));
    };
    Ok(format!("{arch}-{os}"))
}

/// Zig's optimize mode: `OLANG_ZIG_OPTIMIZE` when set, else ReleaseSafe
/// for a release-like profile (safety checks kept, as Rust keeps its
/// bounds checks) and Debug for a debug one.
fn optimize() -> Result<String, String> {
    if let Ok(o) = std::env::var("OLANG_ZIG_OPTIMIZE")
        && !o.trim().is_empty()
    {
        return match o.as_str() {
            "Debug" | "ReleaseSafe" | "ReleaseFast" | "ReleaseSmall" => Ok(o),
            _ => Err(format!(
                "OLANG_ZIG_OPTIMIZE is {o}: it takes Debug, ReleaseSafe, ReleaseFast or ReleaseSmall"
            )),
        };
    }
    Ok(if env("PROFILE")? == "debug" {
        "Debug"
    } else {
        "ReleaseSafe"
    }
    .into())
}

fn try_build(name: &str, root: &Path) -> Result<(), String> {
    let manifest = PathBuf::from(env("CARGO_MANIFEST_DIR")?);
    let root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        manifest.join(root)
    };
    if !root.is_file() {
        return Err(format!("{}: no such Zig file", root.display()));
    }
    let out = PathBuf::from(env("OUT_DIR")?);
    let target = zig_target(&env("TARGET")?)?;
    let mode = optimize()?;
    check_zig()?;

    let pkg = out.join("olang_ext.zig");
    std::fs::write(&pkg, crate::c::ZIG_PACKAGE).map_err(|e| format!("{}: {e}", pkg.display()))?;
    let lib_name = format!("olang_zig_{name}");
    let lib = out.join(if target.ends_with("msvc") {
        format!("{lib_name}.lib")
    } else {
        format!("lib{lib_name}.a")
    });

    let mut cmd = Command::new(zig_command());
    cmd.current_dir(&out)
        .arg("build-lib")
        .arg("-static")
        .arg("-fPIC")
        .arg("-O")
        .arg(&mode)
        .arg("-target")
        .arg(&target)
        // Zig's own runtime helpers (stack probes and the like): Rust's
        // compiler_builtins does not carry them
        .arg("-fcompiler-rt")
        // the machine the binary runs on may not be this one
        .arg("-mcpu")
        .arg("baseline")
        .arg("--cache-dir")
        .arg(out.join("zig-cache"))
        .arg("--name")
        .arg(&lib_name)
        .arg(format!("-femit-bin={}", lib.display()))
        .arg("--dep")
        .arg("olang_ext")
        .arg(format!("-Mroot={}", root.display()))
        .arg(format!("-Molang_ext={}", pkg.display()));
    let status = cmd
        .status()
        .map_err(|e| format!("{} could not be run: {e}", zig_command()))?;
    if !status.success() {
        return Err(format!(
            "Zig could not build {} (its errors are above)",
            root.display()
        ));
    }

    // the key in olang.toml and the name the Zig code exports must agree
    let bytes = std::fs::read(&lib).map_err(|e| format!("{}: {e}", lib.display()))?;
    let found = exported_names(&bytes);
    if !found.iter().any(|f| f == name) {
        return Err(if found.is_empty() {
            format!(
                "{} exports no olang module: add `comptime {{ ol.exportModule(ns, .{{ .name = \"{name}\" }}); }}`",
                root.display()
            )
        } else {
            format!(
                "{} exports the module `{}`, not `{name}`: name the extension after its module",
                root.display(),
                found.join("`, `")
            )
        });
    }

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={lib_name}");
    println!("cargo:rerun-if-env-changed=OLANG_ZIG");
    println!("cargo:rerun-if-env-changed=ZIG");
    println!("cargo:rerun-if-env-changed=OLANG_ZIG_OPTIMIZE");
    // every Zig file beside the root and under it
    if let Some(dir) = root.parent() {
        watch(dir, 0);
    }
    Ok(())
}

fn watch(dir: &Path, depth: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "zig-out" || name == "target" {
            continue;
        }
        if p.is_dir() && depth < 8 {
            watch(&p, depth + 1);
        } else if p.extension().is_some_and(|x| x == "zig" || x == "zon") {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
}

/// The module names a library exports (`olang_ext_module_NAME`).
fn exported_names(bytes: &[u8]) -> Vec<String> {
    let prefix = b"olang_ext_module_";
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i + prefix.len() <= bytes.len() {
        if &bytes[i..i + prefix.len()] == prefix {
            let start = i + prefix.len();
            let end = bytes[start..]
                .iter()
                .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                .map_or(bytes.len(), |n| start + n);
            let n = String::from_utf8_lossy(&bytes[start..end]).into_owned();
            if !n.is_empty() && !out.contains(&n) {
                out.push(n);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// The `module()` of a Zig extension's crate: `olang_ext::zig_module!(strdist);`
/// declares the library's entry point (`olang_ext_module_strdist`) and
/// returns its module.
#[macro_export]
macro_rules! zig_module {
    ($name:ident) => {
        unsafe extern "C" {
            #[link_name = concat!("olang_ext_module_", stringify!($name))]
            fn __olang_ext_zig_entry(api: *const $crate::c::OlApi) -> *const $crate::c::OlModule;
        }

        /// This extension's module, read from its Zig library.
        pub fn module() -> $crate::Module {
            $crate::c::module(stringify!($name), __olang_ext_zig_entry)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_targets_name_zig_targets() {
        assert_eq!(zig_target("aarch64-apple-darwin").unwrap(), "aarch64-macos");
        assert_eq!(zig_target("x86_64-apple-darwin").unwrap(), "x86_64-macos");
        assert_eq!(
            zig_target("x86_64-unknown-linux-gnu").unwrap(),
            "x86_64-linux-gnu"
        );
        assert_eq!(
            zig_target("aarch64-unknown-linux-musl").unwrap(),
            "aarch64-linux-musl"
        );
        assert_eq!(
            zig_target("x86_64-pc-windows-msvc").unwrap(),
            "x86_64-windows-msvc"
        );
        assert!(zig_target("wasm32-unknown-unknown").is_err());
    }

    #[test]
    fn a_library_s_module_names_are_found() {
        let lib =
            b"..olang_ext_module_strdist\0..olang_ext_module_other\0olang_ext_module_strdist\0";
        assert_eq!(exported_names(lib), ["strdist", "other"]);
    }
}
