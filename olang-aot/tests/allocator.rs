//! Which malloc a boxed binary has: jemalloc's, for libc and plugins too, or
//! the sanitizer's in a sanitized build. A sanitized build that got jemalloc
//! would pass every check while checking nothing.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Boxed code (`json` is not the typed back end's).
const PROGRAM: &str = "use json\nprintln(json.parse(\"[1, 2]\"))\n";

/// Linked into the program by the C compiler below: one fault before it
/// starts, on a block libc allocated, so it is seen only when libc's malloc
/// is the sanitizer's too.
const FAULTS: &str = "\
#define _GNU_SOURCE
#include <stdlib.h>
#include <string.h>
static void *volatile lost;
__attribute__((constructor)) static void fault(void) {
    const char *kind = getenv(\"FAULT\");
    if (!kind) return;
    char *volatile block = strdup(\"seven..\");
    if (!strcmp(kind, \"leak\")) { lost = block; block = 0; lost = 0; return; }
    if (!strcmp(kind, \"overflow\")) block[8] = 1;
    free(block);
}
";

fn build(dir: &Path, name: &str, cc: Option<&Path>) -> PathBuf {
    let source = dir.join("program.ol");
    std::fs::write(&source, PROGRAM).unwrap();
    let out = dir.join(name);
    let options = olang_aot::BuildOptions {
        cc: cc.map(|c| c.display().to_string()),
        ..Default::default()
    };
    olang_aot::build(&source, &out, &options).unwrap_or_else(|e| panic!("{name}: {e}"));
    out
}

fn run(binary: &Path, fault: Option<&str>) -> Output {
    let mut command = Command::new(binary);
    command.env("ASAN_OPTIONS", "detect_leaks=1");
    if let Some(fault) = fault {
        command.env("FAULT", fault);
    }
    command.output().unwrap()
}

/// The functions of malloc's family `binary` gives to the libraries it loads.
fn defines_malloc(binary: &Path) -> bool {
    let names = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(binary)
        .output()
        .unwrap();
    String::from_utf8_lossy(&names.stdout)
        .lines()
        .any(|line| line.ends_with(" T malloc"))
}

#[test]
fn boxed_binaries_have_jemalloc_and_sanitized_ones_do_not() {
    let dir = std::env::temp_dir().join(format!("olang-aot-allocator-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let plain = build(&dir, "plain", None);
    assert!(
        defines_malloc(&plain),
        "libc and plugins would not use the binary's malloc"
    );
    assert_eq!(
        String::from_utf8_lossy(&run(&plain, None).stdout),
        "Ok([1, 2])\n"
    );

    let faults = dir.join("faults.c");
    std::fs::write(&faults, FAULTS).unwrap();
    let cc = dir.join("cc");
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\" -c \"*|*\" --version \"*) faults= ;; *) faults='{}' ;; esac\n\
         exec cc -fsanitize=address,undefined -fno-sanitize-recover=all -g -x c $faults -x none \"$@\"\n",
        faults.display()
    );
    std::fs::write(&cc, script).unwrap();
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sanitized = build(&dir, "sanitized", Some(&cc));
    assert!(
        !defines_malloc(&sanitized),
        "the sanitizers' malloc is replaced"
    );
    let clean = run(&sanitized, None);
    assert!(
        clean.status.success(),
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
    for (fault, report) in [
        ("leak", "detected memory leaks"),
        ("overflow", "heap-buffer-overflow"),
    ] {
        let out = run(&sanitized, Some(fault));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(report),
            "{fault} is not reported: {stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
