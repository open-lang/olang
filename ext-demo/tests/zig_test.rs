//! The strdist extension, written in Zig, in a real olang
//! (`olang-demo-zig`): the C ABI and `olang_ext.zig` end to end, on both
//! tiers. Needs Zig 0.17: `make test-zig`.
#![cfg(feature = "zig")]

use std::process::Command;

fn run(src: &str, args: &[&str]) -> (bool, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.ol");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_olang-demo-zig"))
        .args(args)
        .arg(&file)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn both_tiers(src: &str) -> String {
    let (ok, vm, err) = run(src, &[]);
    assert!(ok, "bytecode tier: {err}");
    let (ok, interp, err) = run(src, &["--no-ovm"]);
    assert!(ok, "interpreter: {err}");
    assert_eq!(vm, interp, "the tiers disagree");
    vm
}

#[test]
fn plain_values_cross_both_ways() {
    let out = both_tiers(
        r#"
println(strdist.levenshtein("kitten", "sitting"))
println(strdist.levenshtein("café", "cafe"))
println(strdist.damerau("ab", "ba"))
println(strdist.hamming("karolin", "kathrin"))
println(strdist.jaro_winkler("martha", "marhta") > 0.96)
println(strdist.jaro_winkler("", ""))
"#,
    );
    assert_eq!(out, "3\n1\n1\n3\ntrue\n1.0\n");
}

#[test]
fn a_zig_type_has_a_name_display_fields_and_methods() {
    let out = both_tiers(
        r#"
let idx = strdist.index(["apple", "apply", "maple", "angle", "ample"])
println(idx)
println(typeof(idx))
println(idx.size)
println(idx.closest("appel", 2))
println(strdist.closest(idx, "zzz", 1))
println(len(idx.closest("a")))
println(task.join(spawn { idx.closest("mapel", 1) }))
"#,
    );
    assert_eq!(
        out,
        "Index(5 words)\nIndex\n5\n[(\"apple\", 2), (\"apply\", 2)]\n[(\"ample\", 5)]\n5\nOk([(\"maple\", 2)])\n"
    );
}

#[test]
fn mistakes_raise_naming_the_function_and_the_parameter() {
    let out = both_tiers(
        r#"
println(attempt(() => strdist.levenshtein("a", 1)))
println(attempt(() => strdist.hamming("ab", "abc")))
println(attempt(() => strdist.index([1, 2])))
println(attempt(() => strdist.closest(strdist.index([]), "a", -1)))
println(attempt(() => strdist.closest("not an index", "a")))
println(attempt(() => strdist.levenshtein("a")))
"#,
    );
    assert_eq!(
        out,
        "Err(\"strdist.levenshtein: b must be a String, got Int\")\n\
         Err(\"strdist.hamming: lengths differ: 2 and 3\")\n\
         Err(\"strdist.index: words must be a List of String, got List\")\n\
         Err(\"strdist.closest: limit must be 0 or more, got -1\")\n\
         Err(\"strdist.closest: idx must be an Index, got String\")\n\
         Err(\"strdist.levenshtein takes 2 arguments, got 1\")\n"
    );
}

#[test]
fn a_hot_loop_calls_the_same_zig() {
    let out = both_tiers(
        r#"
let mut total = 0
for i in 0..3000 { total = total + strdist.levenshtein("kitten{i}", "sitting{i}") }
println(total)
"#,
    );
    assert_eq!(out, "9000\n");
}

#[test]
fn ext_list_shows_the_zig_module() {
    let out = Command::new(env!("CARGO_BIN_EXE_olang-demo-zig"))
        .args(["ext", "list"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("strdist"), "{text}");
    assert!(text.contains("jaro_winkler"), "{text}");
    assert!(text.contains("fastmath"), "{text}");
}

#[test]
fn every_kind_of_value_crosses_to_zig_and_back() {
    let out = both_tiers(
        r#"
println(zigdemo.parse_int(" 42 "))
println(zigdemo.parse_int("x"))
println(bytes.to_list(zigdemo.reverse(bytes.from_string("abc"))))
println(zigdemo.swap((1, "one")))
println(zigdemo.stats([3.0, 1, 2.0]))
println(zigdemo.bump(1))
println(zigdemo.bump(1, 10))
println(zigdemo.double_byte(200))
println(zigdemo.describe(#{"name": "a map with a name"}))
println(zigdemo.describe([1]))
println(zigdemo.describe(2.5))
println(zigdemo.mean([]))
println(zigdemo.mean([1.0, 2.0]))
let p = zigdemo.point(1, 2)
println(p)
println(p.x + p.y)
println(p.moved(2))
println(p == zigdemo.point(1, 2))
println(p == zigdemo.point(2, 1))
println(attempt(() => zigdemo.double_byte(300)))
println(attempt(() => zigdemo.fail()))
println(attempt(() => zigdemo.swap((1, 2))))
"#,
    );
    assert_eq!(
        out,
        "Ok(42)\nErr(\"not a number\")\n[99, 98, 97]\n(\"one\", 1)\n\
         #{\"min\": 1.0, \"max\": 3.0, \"n\": 3}\n2\n11\n400\n\
         a map with a name\na list\nFloat\n()\n1.5\n\
         Point(1, 2)\n3\nPoint(3, 2)\ntrue\nfalse\n\
         Err(\"zigdemo.double_byte: x must be an Int in 0..=255, got Int\")\n\
         Err(\"zigdemo.fail: NotReady\")\n\
         Err(\"zigdemo.swap: t must be (Int, String), got Tuple\")\n"
    );
}

#[test]
fn a_long_zig_call_stops_when_its_budget_runs_out() {
    let out = both_tiers(
        r#"
let r = runtime.call_budget(() => zigdemo.spin(), [], 150)
println(r.ok)
println(r.over)
println(r.error)
println(zigdemo.bump(1))
"#,
    );
    assert_eq!(
        out,
        "false\ntrue\nstopped: over its time budget of 150 ms\n2\n"
    );
}

#[test]
fn a_zig_function_s_declared_capability_is_checked_on_every_call() {
    let src = "println(zigdemo.home())\n";
    assert_eq!(both_tiers(src), "home\n");
    for tier in [&["--deny", "env"][..], &["--deny", "env", "--no-ovm"][..]] {
        let (ok, _, err) = run(src, tier);
        assert!(!ok);
        assert!(
            err.contains("capability 'env' denied: zigdemo.home requires it"),
            "{err}"
        );
    }
}
