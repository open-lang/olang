//! `--profile`: the program behaves as it does without it, and its profile
//! names olang functions, inlined ones too, each typed or boxed. The binary
//! is stripped first, so nothing but its own table can say so.
//!
//! Each program runs for half a second or so: a busy virtual machine has
//! sampled every 10 ms where a Mac does every 1 ms.
#![cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Whole-program typed. `step` is small enough to be inlined.
const TYPED: &str = "\
fn step(n: Int) -> Int = (n * 31 + 7) % 1000003
fn spin(rounds: Int) -> Int = {
    let mut n = 1
    for i in range(0, rounds) { n = step(n + i) }
    n
}
println(spin(200000000))
";

/// Boxed, with a thread of its own and a builtin that takes long.
const BOXED: &str = "\
use json
use task
fn keyed(n) = fold(range(0, n), #{}, (m, i) => map_set(m, to_string(i % 500), i))
fn rounds(n) = fold(range(0, n), 0, (total, i) => total + map_len(keyed(2000)))
let worker = spawn rounds(1500)
println(rounds(1500))
println(unwrap(task.join(worker)))
println(json.parse(\"[1]\"))
";

/// Inlined into the runtime's own entry at `-O2`: the builtin is still under
/// the function that calls it. `min` goes through the interpreter, so it is
/// where most of the time is; `max` is answered without it.
const INLINED: &str = "\
use json
let data = unwrap(json.parse(\"[3, 1, 2]\"))
fn total(n) = fold(range(0, n), 0, (a, i) => a + min(i % 7, len(data)))
println(total(6000000))
";

fn build_and_run(dir: &Path, name: &str, source: &str) -> (String, Value) {
    let file = dir.join(format!("{name}.ol"));
    std::fs::write(&file, source).unwrap();
    let build = |out: &str, profile| {
        let out = dir.join(out);
        let options = olang_aot::BuildOptions {
            profile,
            ..Default::default()
        };
        olang_aot::build(&file, &out, &options).unwrap_or_else(|e| panic!("{name}: {e}"));
        out
    };
    let plain = Command::new(build(&format!("{name}-plain"), false))
        .output()
        .unwrap();
    let binary = build(name, true);
    if cfg!(target_os = "linux") {
        assert!(
            Command::new("strip")
                .arg(&binary)
                .status()
                .unwrap()
                .success()
        );
    }
    let wanted = dir.join(format!("{name}.json"));
    let profiled = Command::new(&binary)
        .env("OLANG_PROFILE_OUT", &wanted)
        .output()
        .unwrap();
    assert_eq!(plain.stdout, profiled.stdout, "{name}");
    assert_eq!(plain.stderr, profiled.stderr, "{name}");
    let text = std::fs::read_to_string(&wanted).unwrap();
    (text.clone(), serde_json::from_str(&text).unwrap())
}

/// A function's samples, with those under it, and its mark.
fn function(profile: &Value, name: &str) -> (u64, String) {
    let frames = profile["frames"].as_array().unwrap();
    let found = profile["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| frames[f["frame"].as_u64().unwrap() as usize]["name"] == name);
    let found = found.unwrap_or_else(|| panic!("no {name} in {}", profile["folded"]));
    (
        found["total"].as_u64().unwrap(),
        frames[found["frame"].as_u64().unwrap() as usize]["compiled"].to_string(),
    )
}

#[test]
fn a_profiled_program_writes_its_flame_graph() {
    if !olang_aot::has_runtime_library() {
        eprintln!("no runtime library (set OLANG_AOT_RUNTIME, as tools/gate.sh does); skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("olang-aot-profile-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let (text, typed) = build_and_run(&dir, "typed", TYPED);
    let samples = typed["samples"].as_u64().unwrap();
    assert!(samples > 20, "{text}");
    for name in ["top level", "spin", "step"] {
        let (total, mark) = function(&typed, name);
        assert_eq!(mark, "\"typed\"", "{name}");
        assert!(
            name == "step" || total * 10 > samples * 9,
            "{name} has {total} of {samples}"
        );
    }

    let (text, boxed) = build_and_run(&dir, "boxed", BOXED);
    let samples = boxed["samples"].as_u64().unwrap();
    assert!(samples > 20, "{text}");
    let (total, mark) = function(&boxed, "rounds");
    assert_eq!(mark, "\"boxed\"");
    assert!(
        total * 10 > samples * 7,
        "rounds has {total} of {samples}: {}",
        boxed["folded"]
    );
    assert!(
        boxed["folded"].as_str().unwrap().contains("keyed;"),
        "{}",
        boxed["folded"]
    );
    // both threads: the one the program made is not under its top level
    let (main, _) = function(&boxed, "top level");
    assert!(
        main * 10 < samples * 8,
        "only one thread was sampled: {main} of {samples}"
    );

    let (_, inlined) = build_and_run(&dir, "inlined", INLINED);
    let folded = inlined["folded"].as_str().unwrap();
    assert!(
        folded.starts_with("top level;total;fold;<lambda in total>;min "),
        "{folded}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
