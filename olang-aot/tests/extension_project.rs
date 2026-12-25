//! A project with Rust `[extensions]` compiles: its runtime is built from
//! the manifest `olang ext build` uses, in a folder of its own.
//!
//! Needs a C compiler and builds olang's library, so it runs where the gate
//! gives OLANG_AOT_RUNTIME; skipped without it. The project stays in the
//! target folder, so a second run compiles only what changed.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::Path;
use std::process::Command;

#[test]
fn a_project_with_a_rust_extension_builds_and_calls_it() {
    if std::env::var_os("OLANG_AOT_RUNTIME").is_none() {
        eprintln!("skipped: OLANG_AOT_RUNTIME is not set");
        return;
    }
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("extension_project");
    // what an older run wrote must not stand in for a file this one lacks
    let _ = std::fs::remove_dir_all(dir.join(".olang/aot"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("olang.toml"),
        format!(
            "[package]\nname = \"extension_project\"\nversion = \"0.0.1\"\nauthors = []\n\n\
             [extensions]\nimage = {{ package = \"olang-image\", path = {:?} }}\n",
            tree.join("extensions/image")
        ),
    )
    .unwrap();
    std::fs::write(dir.join("main.ol"), "println(image.new(4, 3))\n").unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_olang-aot"))
        .current_dir(&dir)
        .args(["build", "main.ol", "-O0", "-o", "prog"])
        .env_remove("OLANG_AOT_RUNTIME")
        .env("OLANG_SOURCE", tree)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let ran = Command::new(dir.join("prog")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "Image(4x3)\n");
}
