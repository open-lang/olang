//! A built binary's debug information is olang's: its line table names
//! olang files and lines, and its functions, parameters and locals have
//! their olang names. Read from `OUT.debug` (`OUT.dSYM` on macOS) with
//! `objdump` (`dwarfdump`), so no debugger is needed; skipped, with a
//! note, where that tool is missing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Typed code. The loop of `norm` is written twice (a copy that puts off
/// its Float checks, and the checked one); so is the loop of `total`,
/// whose indexes are proved for one copy.
const TYPED: &str = "\
fn norm(values, count) = {
    let mut squares = 0.0
    for position in 0..count {
        let value = values[position]
        squares = squares + value * value
    }
    squares
}

fn total(numbers, int) = {
    let mut sum = int
    for at in 0..len(numbers) {
        sum = sum + numbers[at]
    }
    sum
}

println(norm([1.5, 2.5], 2))
println(total([1, 2, 3], 4))
";

/// Boxed code (`json` is not the typed back end's), in two files.
const ENTRY: &str = "\
use json
use shapes { describe }

fn all(text) = {
    let parsed = json.parse(text)?
    let suffix = \"!\"
    let shown = map(parsed, (shape) => {
        let words = describe(shape)
        words + suffix
    })
    Ok(shown)
}

println(all(\"[1, [2, 3]]\"))
";

const MODULE: &str = "\
share fn describe(shape) = {
    let kind = typeof(shape)
    \"a ${kind}\"
}
";

/// What the debug information of `binary` says: the lines of each source
/// file that code is for, and every name.
struct DebugInfo {
    lines: BTreeMap<String, BTreeSet<u32>>,
    names: BTreeSet<String>,
}

fn output(tool: &str, args: &[&str], file: &Path) -> Option<String> {
    let out = Command::new(tool).args(args).arg(file).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read(binary: &Path) -> Option<DebugInfo> {
    let mut lines: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut names = BTreeSet::new();
    let beside = |suffix: &str| PathBuf::from(format!("{}{suffix}", binary.display()));
    if cfg!(target_os = "macos") {
        let dsym = beside(".dSYM");
        // `file_names[ 1]:` then `name: "main.ol"`, and rows
        // `0xADDRESS LINE COLUMN FILE ...`, a table per unit
        let mut files: BTreeMap<u32, String> = BTreeMap::new();
        let mut file = 0;
        for line in output("dwarfdump", &["--debug-line"], &dsym)?.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            if line.starts_with("debug_line[") {
                files.clear();
            } else if let Some(rest) = line.strip_prefix("file_names[") {
                file = rest.trim_end_matches("]:").trim().parse().unwrap_or(0);
            } else if words.first() == Some(&"name:") {
                let path = words[1].trim_matches('"');
                files.insert(file, path.rsplit('/').next().unwrap_or(path).to_string());
            } else if words.first().is_some_and(|w| w.starts_with("0x"))
                && words.len() >= 4
                && let (Ok(row), Ok(file)) = (words[1].parse(), words[3].parse::<u32>())
                && let Some(name) = files.get(&file)
            {
                lines.entry(name.clone()).or_default().insert(row);
            }
        }
        for line in output("dwarfdump", &["--debug-info"], &dsym)?.lines() {
            if let Some(name) = line.trim().strip_prefix("DW_AT_name\t(\"") {
                names.insert(name.trim_end_matches("\")").to_string());
            }
        }
    } else {
        let debug = beside(".debug");
        // `main.ol   LINE   0xADDRESS ...`, among the millions of rows of
        // the Rust runtime's
        for line in output("objdump", &["--dwarf=decodedline"], &debug)?
            .lines()
            .filter(|l| l.contains(".ol "))
        {
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.len() >= 3
                && words[2].starts_with("0x")
                && let Ok(row) = words[1].parse()
            {
                lines.entry(words[0].to_string()).or_default().insert(row);
            }
        }
        // `<..>   DW_AT_name        : (indirect string, offset: 0x..): norm__main`
        for line in output("objdump", &["--dwarf=info"], &debug)?.lines() {
            if line.contains("DW_AT_name")
                && let Some((_, name)) = line.rsplit_once(": ")
            {
                names.insert(name.trim().to_string());
            }
        }
    }
    Some(DebugInfo { lines, names })
}

fn check(info: &DebugInfo, file: &str, lines: &[u32], names: &[&str]) {
    let found = info
        .lines
        .get(file)
        .unwrap_or_else(|| panic!("no line table for {file}: {:?}", info.lines.keys()));
    for line in lines {
        assert!(found.contains(line), "{file}:{line} has no code: {found:?}");
    }
    for name in names {
        assert!(
            info.names.contains(*name),
            "no `{name}` in the debug information"
        );
    }
}

#[test]
fn debug_information_is_in_olang_terms() {
    if !olang_aot::has_runtime_library() {
        eprintln!("no runtime library (set OLANG_AOT_RUNTIME, as tools/gate.sh does); skipped");
        return;
    }
    let tool = if cfg!(target_os = "macos") {
        "dwarfdump"
    } else {
        "objdump"
    };
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    for needed in [tool, &cc] {
        if Command::new(needed).arg("--version").output().is_err() {
            eprintln!("no `{needed}`; skipped");
            return;
        }
    }
    let dir = std::env::temp_dir().join(format!("olang-aot-debug-info-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let typed = write("typed.ol", TYPED);
    let entry = write("main.ol", ENTRY);
    write("shapes.ol", MODULE);
    let c = olang_aot::compile_units(&typed, TYPED, 1, true).expect("compiles");
    assert!(!c.boxed);
    // every copy of `norm`'s loop goes back to the line it starts at
    assert!(
        c.c.matches("\n#line 3\n").count() >= 2,
        "the copies of a loop have its lines:\n{}",
        c.c
    );
    assert!(olang_aot::compile(&entry, ENTRY).unwrap().boxed);

    let build = |source: &Path, opt: &str| {
        let binary = dir.join(format!("{}{opt}", source.file_stem().unwrap().display()));
        let opts = olang_aot::BuildOptions {
            opt: opt.into(),
            jobs: Some(1),
            ..Default::default()
        };
        olang_aot::build(source, &binary, &opts).unwrap();
        read(&binary).expect("the debug information reads")
    };
    for opt in ["-O0", "-O2"] {
        // optimizing, clang leaves no code for a line that only binds a
        // constant or names the result
        let lines: &[u32] = if cfg!(target_os = "macos") && opt == "-O2" {
            &[3, 4, 5, 12, 13, 18, 19]
        } else {
            &[2, 3, 4, 5, 7, 11, 12, 13, 15, 18, 19]
        };
        // `int` is C's, so that parameter has a number
        check(
            &build(&typed, opt),
            "typed.ol",
            lines,
            &[
                "norm__typed",
                "values",
                "count",
                "squares",
                "position",
                "value",
                "total__typed",
                "numbers",
                "int_2",
                "sum",
            ],
        );
    }
    let boxed = build(&entry, "-O0");
    check(
        &boxed,
        "main.ol",
        &[5, 6, 7, 8, 9, 11, 14],
        &[
            "all__main",
            "text",
            "parsed",
            "shown",
            "lambda__main",
            "shape",
            "words",
            "suffix",
        ],
    );
    check(&boxed, "shapes.ol", &[2, 3], &["describe__shapes", "kind"]);
    let _ = std::fs::remove_dir_all(&dir);
}
