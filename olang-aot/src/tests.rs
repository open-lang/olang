use super::*;

fn refuse(src: &str) -> CompileError {
    compile_to_c(src, "t.ol").expect_err("should be refused")
}

#[test]
fn a_variable_holding_two_list_kinds_compiles_typed() {
    // Two lists of different element kinds: kept apart by their numbers.
    let c = crate::compile_to_c("let mut x = [1]\nx = [\"a\"]\nprintln(x)\n", "t.ol")
        .expect("compiles typed");
    assert!(
        c.contains("ol_dyn_new("),
        "a list stored as a value of several kinds"
    );
}

#[test]
fn a_variable_holding_two_scalar_kinds_compiles_typed() {
    let c = crate::compile_to_c("let mut x = 1\nx = 2.5\nprintln(x + 1)\n", "t.ol")
        .expect("compiles typed");
    assert!(
        c.contains("ol_dyn_new(2, 0"),
        "a Float stored as a value of several kinds"
    );
}

#[test]
fn what_is_not_compiled_yet_says_so() {
    assert!(
        refuse(
            "fn f() = {\n    let mut k = 1\n    let g = (x) => x + k\n    g(1)\n}\nprintln(f())\n"
        )
        .message
        .contains("lambda capturing")
    );
    assert!(
        refuse("println(json.parse(\"1\"))\n")
            .message
            .contains("json.parse")
    );
}

#[test]
fn assigning_an_immutable_binding_is_an_error() {
    assert!(
        refuse("let x = 1\nx = 2\n")
            .message
            .contains("not declared `let mut`")
    );
}

#[test]
fn a_function_is_specialized_per_argument_kind() {
    let c = compile_to_c(
        "fn twice(x) = x + x\nprintln(twice(2))\nprintln(twice(2.5))\n",
        "t.ol",
    )
    .unwrap();
    assert!(
        c.contains("static int64_t olf1_twice(int64_t d_, int64_t v0)"),
        "{c}"
    );
    assert!(
        c.contains("static double olf2_twice(int64_t d_, double v0)"),
        "{c}"
    );
}

#[test]
fn recursion_settles_on_the_base_case_kind() {
    let c = compile_to_c(
        "fn fib(n) = if n < 2 => n else => fib(n - 1) + fib(n - 2)\nprintln(fib(10))\n",
        "t.ol",
    )
    .unwrap();
    assert!(c.contains("static int64_t olf1_fib(int64_t d_, int64_t v0)"));
}

#[test]
fn a_declared_parameter_kind_is_held_to() {
    let e = refuse("fn f(n: Int) = n\nprintln(f(1.5))\n");
    assert!(e.message.contains("declared Int"), "{e}");
}

#[test]
fn maps_and_records_outside_the_compiled_forms_are_refused_with_a_reason() {
    let cases = [
        ("let m = #{ 1.5: 1 }\n", 1, "a map key of Float"),
        (
            "let m = map_set(#{ \"a\": 1 }, \"b\", \"x\")\n",
            1,
            "a map holding both Int and String",
        ),
        (
            "let r = { a: 1 }\nprintln(map_set(r, \"b\", 2))\n",
            2,
            "map_set of a record",
        ),
        (
            "let m = #{ \"a\": 1 }\nlet xs = [m.a]\n",
            2,
            "holding Int or ()",
        ),
        (
            "println(#{ \"a\": 1 } == { a: 1 })\n",
            1,
            "not compiled natively yet",
        ),
        (
            "let k = \"a\"\nlet r = { a: 1 }\nprintln(r[k])\n",
            3,
            "computed key",
        ),
        (
            "let r = { a: 1 }\nfor (k, v) in entries(r) { println(k) }\n",
            2,
            "`entries` of { a: Int }",
        ),
        ("let p = { \"two words\": 1 }\n", 1, "not a name"),
    ];
    for (src, line, why) in cases {
        let e = refuse(src);
        assert_eq!(e.line, line, "{src}: {e}");
        assert!(e.message.contains(why), "{src}: {e}");
    }
}

#[test]
fn a_record_update_of_the_same_fields_writes_in_place() {
    let c = compile_to_c(
        "let mut p = { x: 1.0, n: 0 }\nfor i in 0..3 { p = { ...p, x: p.x * 2.0, n: p.n + 1 } }\nprintln(p)\n",
        "t.ol",
    )
    .unwrap();
    assert!(c.contains("g0 = ol_rec_own(g0);"), "{c}");
    assert!(!c.contains("ol_rec_new(2, UINT64_C(0));\n        "), "{c}");
}

#[test]
fn a_float_local_is_checked_where_it_is_used_and_names_its_own_line() {
    let c = compile_to_c(
        "fn f(a: Float, b: Float) -> Float = {\n    let x = a * b\n    let y = a + 1.0\n    let z = y * 2.0\n    x + z\n}\nprintln(f(1e300, 1e10))\n",
        "t.ol",
    )
    .unwrap();
    assert_eq!(c.matches("__builtin_fabs").count(), 1, "{c}");
    // Recomputed oldest first, each operation at its own line.
    let at = |s: &str| c.find(s).unwrap_or_else(|| panic!("{s} missing: {c}"));
    assert!(at("ol_fmul(v0, v1, OL_W(OL_P(2, 5)))") < at("ol_fadd(v0, (1.0), OL_W(OL_P(3, 5)))"));
    assert!(
        at("ol_fadd(v0, (1.0), OL_W(OL_P(3, 5)))") < at("ol_fmul(v3, (2.0), OL_W(OL_P(4, 5)))")
    );
}

#[test]
fn a_float_sum_is_checked_once_a_stretch_and_a_printing_loop_every_turn() {
    let sum = |line: &str| {
        let src = format!(
            "fn f(xs: List, n: Int) -> Float = {{\n    let mut s = 0.0\n    for i in 0..n {{\n        s = s + xs[i] * 2.0\n        {line}\n    }}\n    s\n}}\nprintln(f([1.5, 2.5], 2))\n"
        );
        compile_to_c(&src, "t.ol").unwrap()
    };
    assert!(sum("").contains("goto fredo"));
    assert!(!sum("println(s)").contains("goto fredo"));
}

#[test]
fn a_lambda_reading_the_let_it_is_bound_to_is_refused_in_a_function() {
    let e = refuse(
        "fn countdown_from(n) = {\n    let go = (k) => if k == 0 => \"liftoff\" else => go(k - 1)\n    go\n}\nprintln(countdown_from(3)(3))\n",
    );
    assert!(e.message.contains("the `let` it is being bound to"), "{e}");
}

#[test]
fn a_closure_is_its_own_function_with_its_captures_first() {
    let c = compile_to_c("fn adder(k) = (x) => x + k\nprintln(adder(3)(4))\n", "t.ol").unwrap();
    assert!(
        c.contains("static int64_t olf2_lambda(int64_t d_, int64_t v1, int64_t v0)"),
        "{c}"
    );
}

#[test]
fn a_boxed_refusal_names_its_line_once() {
    let dir = std::env::temp_dir().join(format!("olang-aot-refusal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("r.ol");
    let src = "let xs = [1, \"a\"]\nfn f() = {\n    continue\n}\nprintln(xs)\n";
    std::fs::write(&file, src).unwrap();
    let e = match crate::compile(&file, src) {
        Ok(_) => panic!("compiled"),
        Err(e) => e,
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(e.line, 3, "{e}");
    assert_eq!(e.to_string().matches("line 3").count(), 1, "{e}");
}

/// A project folder with `olang.toml` and `files`, compiled from `entry`:
/// the C, or the refusal.
fn compile_in_project(
    tag: &str,
    manifest: &str,
    files: &[(&str, &str)],
    entry: &str,
) -> Result<String, CompileError> {
    let dir = std::env::temp_dir().join(format!("olang-aot-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("olang.toml"), manifest).unwrap();
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let file = dir.join(entry);
    let source = std::fs::read_to_string(&file).unwrap();
    let out = crate::compile(&file, &source).map(|o| o.c);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

#[test]
fn a_project_uses_itself_by_its_package_name() {
    let c = compile_in_project(
        "selfpkg",
        "[package]\nname = \"selfpkg\"\nversion = \"0.1.0\"\n",
        &[
            ("index.ol", "share fn hi() = \"hi\"\n"),
            ("examples/main.ol", "use selfpkg { hi }\nprintln(hi())\n"),
        ],
        "examples/main.ol",
    )
    .unwrap();
    assert!(
        !c.contains("Cannot find module"),
        "the `use` did not resolve"
    );
}

#[test]
fn a_projects_extension_is_a_module_of_olangs_own() {
    let c = compile_in_project(
        "extuse",
        "[package]\nname = \"extuse\"\nversion = \"0.1.0\"\n\n[extensions]\ntray = { path = \"rust/tray\" }\n",
        &[("main.ol", "use tray\nuse tray { show }\nprintln(tray.version())\n")],
        "main.ol",
    )
    .unwrap();
    assert!(
        !c.contains("Cannot find module"),
        "`use tray` did not resolve"
    );
}
