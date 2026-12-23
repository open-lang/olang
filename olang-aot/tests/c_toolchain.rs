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
