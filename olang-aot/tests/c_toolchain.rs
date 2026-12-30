//! A build without a working C compiler says what to install, before it
//! compiles anything, and never shows the C compiler's own errors.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// What a failed build in `dir` says, with `CC` and `PATH` as given.
fn refusal(dir: &Path, cc: Option<&Path>, path: &str) -> String {
    let mut build = Command::new(env!("CARGO_BIN_EXE_olang-aot"));
    build
        .args(["build", "program.ol", "-o", "program"])
        .current_dir(dir);
    build
        .env("PATH", path)
        .env("OLANG_AOT_CACHE_DIR", dir.join("cache"))
        .env_remove("CC");
    if let Some(cc) = cc {
        build.env("CC", cc);
    }
    let done = build.output().unwrap();
    assert_eq!(done.status.code(), Some(1));
    assert!(!dir.join("program").exists() && !dir.join("program.capabilities.json").exists());
    String::from_utf8(done.stderr).unwrap()
}

#[test]
fn a_build_without_a_c_compiler_says_what_to_install() {
    let dir = std::env::temp_dir().join(format!("olang-aot-toolchain-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("program.ol"), "println(1)\n").unwrap();

    // on macOS /usr/bin/cc may still be there, but not on this PATH
    let none = refusal(&dir, None, "");
    assert!(
        none.contains("needs a C compiler") && none.contains("Install"),
        "{none}"
    );

    // one that compiles nothing, then one that only does not link
    let cc = dir.join("broken-cc");
    let path = std::env::var("PATH").unwrap();
    for (works_with, cannot) in [("nothing", "cannot compile"), ("-c", "cannot link")] {
        let script = format!(
            "#!/bin/sh\ncase \" $* \" in *\" {works_with} \"*) exec cc \"$@\" ;; esac\necho 'ld: raw error' >&2\nexit 1\n"
        );
        std::fs::write(&cc, script).unwrap();
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
        let said = refusal(&dir, Some(&cc), &path);
        assert!(said.contains(cannot) && said.contains("Install"), "{said}");
        assert!(!said.contains("raw error"), "{said}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The macOS `built` says it needs (`LC_BUILD_VERSION`'s `minos`).
#[cfg(target_os = "macos")]
fn macos_needed(built: &Path) -> String {
    let shown = Command::new("otool").arg("-l").arg(built).output().unwrap();
    let text = String::from_utf8(shown.stdout).unwrap();
    text.lines()
        .find_map(|l| l.trim().strip_prefix("minos "))
        .unwrap_or_default()
        .to_string()
}

#[cfg(target_os = "macos")]
#[test]
fn a_program_starts_on_a_macos_older_than_the_one_it_was_built_on() {
    let dir = std::env::temp_dir().join(format!("olang-aot-minos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("program.ol"), "println(1)\n").unwrap();
    for (asked, needed) in [(None, "11.0"), (Some("13.0"), "13.0")] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_olang-aot"));
        build
            .args(["build", "program.ol", "-o", "program"])
            .current_dir(&dir)
            .env("OLANG_AOT_CACHE_DIR", dir.join("cache"))
            .env_remove("MACOSX_DEPLOYMENT_TARGET");
        if let Some(v) = asked {
            build.env("MACOSX_DEPLOYMENT_TARGET", v);
        }
        let done = build.output().unwrap();
        let said = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "{said}");
        // a runtime built for a newer macOS makes the linker warn
        assert!(!said.contains("built for newer"), "{said}");
        assert_eq!(macos_needed(&dir.join("program")), needed);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
