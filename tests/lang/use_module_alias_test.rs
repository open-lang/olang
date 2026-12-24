//! `use a.b as x` binds the module's namespace as `x`, and nothing else
//! unless a list follows.

use olang::{Interpreter, Parser, Value};
use std::path::Path;

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, src) in [
        ("core/search.ol", "share fn find(x) = \"core \" + x\n"),
        (
            "face/search.ol",
            "share fn find(x) = \"face \" + x\nshare let limit = 3\n",
        ),
    ] {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, src).unwrap();
    }
    dir
}

fn run_in(dir: &Path, src: &str) -> Result<String, String> {
    let program = Parser::new().parse(src).map_err(|e| e.to_string())?;
    let mut interpreter = Interpreter::new();
    interpreter.set_current_file(&dir.join("main.ol"));
    interpreter
        .eval_program(program)
        .map(|v| match v {
            Value::String(ref s) => s.to_string(),
            other => other.to_string(),
        })
        .map_err(|e| e.to_string())
}

#[test]
fn two_modules_of_one_last_name_are_both_reached() {
    let dir = project();
    let got = run_in(
        dir.path(),
        "use core.search {}\nuse face.search as fs2\nsearch.find(\"a\") + \", \" + fs2.find(\"b\")\n",
    );
    assert_eq!(got.unwrap(), "core a, face b");
}

#[test]
fn the_alias_is_all_an_alias_binds() {
    let dir = project();
    for name in ["find(\"a\")", "limit", "search.find(\"a\")"] {
        let got = run_in(dir.path(), &format!("use face.search as s\n{name}\n"));
        assert!(got.is_err(), "{name}: {got:?}");
    }
}

#[test]
fn a_list_after_the_alias_binds_its_names_too() {
    let dir = project();
    let got = run_in(
        dir.path(),
        "use face.search as s { limit as most }\nshow(most + s.limit)\n",
    );
    assert_eq!(got.unwrap(), "6");
}

#[test]
fn a_stdlib_module_takes_an_alias() {
    let dir = project();
    let got = run_in(dir.path(), "use base64 as b\nb.encode(\"hi\")\n");
    assert_eq!(got.unwrap(), "aGk=");
}

#[test]
fn an_alias_the_program_already_binds_is_refused() {
    let dir = project();
    let err = run_in(dir.path(), "let s = 1\nuse face.search as s\ns\n").unwrap_err();
    assert!(err.contains("would replace"), "{err}");
}

#[test]
fn share_use_takes_no_module_alias() {
    let err = Parser::new()
        .parse("share use core.search as s\n")
        .expect_err("refused")
        .to_string();
    assert!(err.contains("re-exports names"), "{err}");
}

#[test]
fn the_other_forms_still_parse() {
    for src in [
        "use core.search {}\n",
        "use core.search { find as f }\n",
        "use core.search { find, other as o }\n",
        "use core.search\n",
    ] {
        assert!(Parser::new().parse(src).is_ok(), "{src}");
    }
}
