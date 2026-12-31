//! Each program in tests/programs is compiled to a native binary and run;
//! its output must be what `olang run` printed (`NAME.out`, recorded from
//! olang itself), and a program with `NAME.err` must fail with that
//! error (a runtime error's message, or `Type error: ...` as written)
//! after printing what olang printed first. With `NAME.stderr` (what
//! `olang run tests/programs/NAME.ol` printed to stderr, run from this
//! crate's folder, with that folder's path taken out) the whole report
//! must read the same (with `NAME.stderr_head`, its first lines, for a
//! report too long to keep). A program named `typed_*` must compile with the
//! typed back end, not the boxed one.
//!
//! Needs a C compiler (`$CC` or `cc`); skipped, with a note, without one.

use std::path::{Path, PathBuf};
use std::process::Command;

fn have_cc() -> bool {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    Command::new(cc).arg("--version").output().is_ok()
}

/// Whether a program printed what olang did when its `.out` was recorded, on
/// a Mac. Another system's `sin` or `cbrt` can round the last digit the other
/// way, so there a number with a decimal point may differ by that much.
fn same_output(want: &str, got: &str) -> bool {
    if want == got || cfg!(target_os = "macos") {
        return want == got;
    }
    fn tokens(s: &str) -> Vec<&str> {
        s.split_inclusive([' ', ',', '[', ']', '(', ')', '\n'])
            .collect()
    }
    fn close(a: &str, b: &str) -> bool {
        let end = |c: char| " ,[]()\n".contains(c);
        let (x, y) = (a.trim_end_matches(end), b.trim_end_matches(end));
        if a[x.len()..] != b[y.len()..] || !x.contains('.') || !y.contains('.') {
            return false;
        }
        match (x.parse::<f64>(), y.parse::<f64>()) {
            (Ok(x), Ok(y)) => (x - y).abs() <= x.abs() * 1e-15,
            _ => false,
        }
    }
    let (want, got) = (tokens(want), tokens(got));
    want.len() == got.len() && want.iter().zip(&got).all(|(a, b)| a == b || close(a, b))
}

fn run_one(src: &Path, dir: &Path, split: bool) -> Result<(), String> {
    let name = src.file_stem().unwrap().to_str().unwrap();
    let exe = dir.join(name);
    if name.starts_with("typed_") {
        let source = std::fs::read_to_string(src).map_err(|e| format!("{name}: {e}"))?;
        olang_aot::compile_to_c(&source, &src.display().to_string())
            .map_err(|e| format!("{name}: not compiled typed: {e}"))?;
    }
    // every other program, when boxed, is split into units, so both ways
    // of building are held to olang's output (the units kept beside the
    // binary, in the folder removed after)
    let opts = olang_aot::BuildOptions {
        jobs: Some(if split { 3 } else { 1 }),
        keep_c: split,
        ..Default::default()
    };
    // named as `olang run` was given it when its report was recorded
    let src = src
        .strip_prefix(env!("CARGO_MANIFEST_DIR"))
        .map_or(src, |rel| rel.strip_prefix("/").unwrap_or(rel));
    olang_aot::build(src, &exe, &opts).map_err(|e| format!("{name}: build: {e}"))?;
    if !olang_aot::capabilities_path(&exe).is_file() {
        return Err(format!("{name}: no capability profile beside the binary"));
    }
    let out = Command::new(&exe)
        .output()
        .map_err(|e| format!("{name}: run: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected = std::fs::read_to_string(src.with_extension("out")).unwrap_or_default();
    if !same_output(&expected, &stdout) {
        return Err(format!(
            "{name}: output differs\n--- olang\n{expected}--- native\n{stdout}"
        ));
    }
    match std::fs::read_to_string(src.with_extension("err")) {
        Ok(msg) => {
            let msg = msg.trim();
            // A `.err` naming its kind (`Type error: ...`), or an error
            // olang gives no kind (`Error: Pattern match failed`), is
            // matched as written; any other is a runtime error's message.
            let want = if let Some(plain) = msg.strip_prefix("Error: ") {
                plain.to_string()
            } else if msg.starts_with("Type error: ") {
                msg.to_string()
            } else {
                format!("Runtime error: {msg}")
            };
            // the report wraps a long message onto `  │ ` lines
            let unwrapped = stderr.replace("\n  │ ", " ");
            if out.status.code() != Some(1) || !unwrapped.contains(&want) {
                return Err(format!(
                    "{name}: expected the error `{msg}`, got {:?}: {stderr}",
                    out.status.code()
                ));
            }
            let here = format!("{}/", env!("CARGO_MANIFEST_DIR"));
            if let Ok(want) = std::fs::read_to_string(src.with_extension("stderr")) {
                let got = stderr.replace(&here, "");
                if got != want {
                    return Err(format!(
                        "{name}: the error report differs\n--- olang\n{want}--- native\n{got}"
                    ));
                }
            }
            // A report too long to keep (100000 frames) is kept as its
            // first lines, `NAME.stderr_head`.
            if let Ok(want) = std::fs::read_to_string(src.with_extension("stderr_head")) {
                let got = stderr.replace(&here, "");
                if !got.starts_with(&want) {
                    let shown: String = got
                        .lines()
                        .take(want.lines().count())
                        .map(|l| format!("{l}\n"))
                        .collect();
                    return Err(format!(
                        "{name}: the error report begins differently\n--- olang\n{want}--- native\n{shown}"
                    ));
                }
            }
        }
        Err(_) => {
            if !out.status.success() {
                return Err(format!("{name}: failed: {stderr}"));
            }
        }
    }
    Ok(())
}

#[test]
fn programs_match_olang() {
    if !olang_aot::has_runtime_library() {
        eprintln!("no runtime library (set OLANG_AOT_RUNTIME, as tools/gate.sh does); skipped");
        return;
    }
    if !have_cc() {
        eprintln!("no C compiler; skipped");
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/programs");
    let dir = std::env::temp_dir().join(format!("olang-aot-tests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut srcs: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "ol"))
        .collect();
    srcs.sort();
    // split even the smallest program when it is split at all, into
    // units of a few functions, their objects cached in the test's folder
    unsafe {
        std::env::set_var("OLANG_AOT_MIN_UNIT_BYTES", "1");
        std::env::set_var("OLANG_AOT_UNIT_BYTES", "4096");
        std::env::set_var("OLANG_AOT_CACHE_DIR", dir.join("cache"));
    }
    let failures: Vec<String> = srcs
        .iter()
        .enumerate()
        .filter_map(|(i, s)| run_one(s, &dir, i % 2 == 1).err())
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    assert!(srcs.len() >= 10);
}
