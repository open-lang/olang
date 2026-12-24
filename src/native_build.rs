//! `olang build --native` and `olang check --native`: the hand-off to the
//! native compiler, and where it is.
//!
//! What a native build needs, apart from a C compiler, is one folder: the
//! compiler, its runtime archives and `native.json`, which says what they
//! were made for. It is looked for in this order:
//!
//! 1. `$OLANG_NATIVE`, when set; nowhere else then.
//! 2. The folder of this olang's binary, links followed: a checkout's
//!    `target/release`. Those have no `native.json`.
//! 3. `../lib/olang/native` from there: a toolchain's, or a Homebrew
//!    prefix's.
//! 4. `~/.olang/toolchains/<this version>/lib/olang/native`, for an olang
//!    otc did not install.

use std::path::{Path, PathBuf};
use std::process::Command;

pub mod c_compiler;
pub mod settings;

/// The folder of an installed olang's native files, from its prefix (the
/// folder that holds `bin`).
pub const FOLDER: &str = "lib/olang/native";

/// What `native.json` says the folder was made for.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// The olang version, exactly.
    pub olang: String,
    /// The machine the compiler runs on and builds for (`target`).
    pub target: String,
    /// Each file, with its size and SHA-256.
    #[serde(default)]
    pub files: std::collections::BTreeMap<String, FileRecord>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileRecord {
    pub size: u64,
    pub sha256: String,
}

pub const MANIFEST: &str = "native.json";

/// The archive every native folder has.
pub const RUNTIME: &str = "libolang_aot_runtime.a";

/// The command that installs or repairs the native folder.
pub const INSTALL: &str = "otc toolchain native";

pub fn compiler_name() -> &'static str {
    if cfg!(windows) {
        "olang-aot.exe"
    } else {
        "olang-aot"
    }
}

/// This machine, as olang's downloads name it (`linux-x64`).
pub fn target() -> String {
    let os = std::env::consts::OS;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

/// The machines a release has native files for, as `target` names them
/// (.github/workflows/release.yml and tools/release-mac.sh build them).
pub const RELEASED: &[&str] = &["macos-arm64", "linux-x64"];

/// Why no release has native files for the olang running here, if none has.
pub fn unreleased() -> Option<String> {
    let here = target();
    if cfg!(target_env = "musl") {
        return Some(
            "native builds need Linux with glibc, and this is olang's static (musl) build".into(),
        );
    }
    (!RELEASED.contains(&here.as_str())).then(|| {
        format!(
            "native builds are for {}, and this machine is {here}",
            RELEASED.join(" and ")
        )
    })
}

/// The folders to look in for the olang binary `olang`, version `version`.
pub fn places(olang: &Path, version: &str) -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("OLANG_NATIVE").filter(|d| !d.is_empty()) {
        return vec![PathBuf::from(dir)];
    }
    let real = olang.canonicalize().unwrap_or_else(|_| olang.to_path_buf());
    let mut places = Vec::new();
    if let Some(bin) = real.parent() {
        places.push(bin.to_path_buf());
        places.extend(bin.parent().map(|prefix| prefix.join(FOLDER)));
    }
    if let Some(toolchains) = crate::home::toolchains() {
        let managed = toolchains.join(version).join(FOLDER);
        if !places.contains(&managed) {
            places.push(managed);
        }
    }
    places
}

/// The folder that has the native compiler of the olang binary `olang`.
pub fn folder_of(olang: &Path, version: &str) -> Option<PathBuf> {
    places(olang, version)
        .into_iter()
        .find(|dir| dir.join(compiler_name()).is_file())
}

/// The manifest of a native folder: `None` when it has none (a checkout).
pub fn manifest_of(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join(MANIFEST);
    match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
    }
}

/// Where native builds keep their objects for the next build:
/// `$OLANG_AOT_CACHE_DIR`, else in the user's cache folder.
pub fn cache() -> Option<PathBuf> {
    let set = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = set("OLANG_AOT_CACHE_DIR") {
        return Some(dir);
    }
    if cfg!(target_os = "macos") {
        return Some(set("HOME")?.join("Library/Caches/olang-aot"));
    }
    let user = set("XDG_CACHE_HOME").or_else(|| Some(set("HOME")?.join(".cache")))?;
    Some(user.join("olang-aot"))
}

/// Why the files in `dir` cannot serve olang `version` on this machine, if
/// they cannot. Sizes are compared, not checksums: this runs on every
/// native build.
pub fn unfit(dir: &Path, version: &str) -> Option<String> {
    let manifest = match manifest_of(dir) {
        Ok(manifest) => manifest,
        Err(why) => return Some(why),
    };
    let Some(manifest) = manifest else {
        return (!dir.join(RUNTIME).is_file())
            .then(|| format!("{RUNTIME} is missing from {}", dir.display()));
    };
    if manifest.olang != version {
        return Some(format!(
            "the native files in {} are olang {}'s, and this is olang {version}",
            dir.display(),
            manifest.olang
        ));
    }
    if manifest.target != target() {
        return Some(format!(
            "the native files in {} are for {}, and this machine is {}",
            dir.display(),
            manifest.target,
            target()
        ));
    }
    manifest
        .files
        .iter()
        .find_map(|(name, record)| match std::fs::metadata(dir.join(name)) {
            Err(_) => Some(format!("{name} is missing from {}", dir.display())),
            Ok(file) if file.len() != record.size => Some(format!(
                "{name} in {} is not the file that was installed",
                dir.display()
            )),
            Ok(_) => None,
        })
}

/// The compiler for the olang running now, or what to do to get it.
pub fn compiler() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let Some(dir) = folder_of(&exe, crate::VERSION) else {
        if let Some(dir) = std::env::var_os("OLANG_NATIVE").filter(|d| !d.is_empty()) {
            return Err(format!(
                "OLANG_NATIVE is {}, and there is no native compiler in it",
                Path::new(&dir).display()
            ));
        }
        if let Some(why) = unreleased() {
            return Err(why);
        }
        return Err(format!(
            "the native compiler for olang {} is not installed.\nInstall it with `{INSTALL}`.",
            crate::VERSION
        ));
    };
    match unfit(&dir, crate::VERSION) {
        Some(why) => Err(format!("{why}.\nInstall the right ones with `{INSTALL}`.")),
        None => Ok(dir.join(compiler_name())),
    }
}

/// Whether the command line is `build` or `check` with `--native`: the
/// compiler links a project's Rust extensions itself, so such a command
/// needs no olang of the project's own.
pub fn asked(args: &[String]) -> bool {
    let own = args.iter().skip(1).take_while(|a| *a != "--");
    let command = own.clone().find(|a| !a.starts_with('-'));
    command.is_some_and(|c| c == "build" || c == "check") && own.clone().any(|a| a == "--native")
}

/// The program a path names: a file, or a folder's `main.ol`.
pub fn program(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    let main = path.join("main.ol");
    if main.is_file() {
        return Ok(if path == Path::new(".") {
            PathBuf::from("main.ol")
        } else {
            main
        });
    }
    Err(format!(
        "{} has no main.ol; name the program's file",
        path.display()
    ))
}

/// Run the compiler's `command` on `path` and return its exit code.
/// `Err` is a misuse or a missing compiler, not yet said.
pub fn hand_over(command: &str, path: &Path, args: &[String]) -> Result<i32, String> {
    let file = program(path)?;
    let compiler = compiler()?;
    let status = Command::new(&compiler)
        .arg(command)
        .arg(&file)
        .args(args)
        // found by now, and no setting of the compiler's
        .env_remove("OLANG_NATIVE")
        .status()
        .map_err(|e| format!("could not run {}: {e}", compiler.display()))?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(String::from).collect()
    }

    #[test]
    fn a_native_command_is_known_by_its_own_options() {
        assert!(asked(&args("olang build --native a.ol")));
        assert!(asked(&args("olang check a.ol --native")));
        assert!(!asked(&args("olang build a.ol")));
        assert!(!asked(&args("olang a.ol --native")));
        assert!(!asked(&args("olang run a.ol -- build --native")));
    }

    #[test]
    fn files_of_another_olang_or_changed_ones_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        assert!(unfit(dir, "1.0.0").unwrap().contains("missing"));
        std::fs::write(dir.join(RUNTIME), "abc").unwrap();
        assert_eq!(unfit(dir, "1.0.0"), None);
        let write = |olang: &str, target: &str, size: u64| {
            let record = FileRecord {
                size,
                sha256: String::new(),
            };
            let files = [(RUNTIME.to_string(), record)].into();
            let manifest = Manifest {
                format: 1,
                olang: olang.into(),
                target: target.into(),
                files,
            };
            std::fs::write(
                dir.join(MANIFEST),
                serde_json::to_string(&manifest).unwrap(),
            )
            .unwrap();
        };
        write("1.0.0", &target(), 3);
        assert_eq!(unfit(dir, "1.0.0"), None);
        assert!(unfit(dir, "1.0.1").unwrap().contains("olang 1.0.0's"));
        write("1.0.0", "other-x64", 3);
        assert!(unfit(dir, "1.0.0").unwrap().contains("for other-x64"));
        write("1.0.0", &target(), 4);
        assert!(unfit(dir, "1.0.0").unwrap().contains("not the file"));
    }
}
