//! `xs[i] ?? d`: the default stands in for an item outside a list, on
//! the interpreter and in a function hot enough for the bytecode tier.

use olang::{Interpreter, Parser, Value};

fn run(src: &str) -> Result<String, String> {
    let program = Parser::new().parse(src).map_err(|e| e.to_string())?;
    Interpreter::new()
        .eval_program(program)
        .map(|v| match v {
            Value::String(ref s) => s.to_string(),
            other => other.to_string(),
        })
        .map_err(|e| e.to_string())
}

#[test]
fn an_index_outside_the_list_takes_the_default() {
    for (src, want) in [
        ("show([1, 2][1] ?? 9)", "2"),
        ("show([1, 2][2] ?? 9)", "9"),
        ("show([1, 2][-1] ?? 9)", "9"),
        ("show([][0] ?? 9)", "9"),
        ("show([1, ()][1] ?? 9)", "9"),
        ("show(([1, 2][5]) ?? 9)", "9"),
        ("show([1][4] ?? [2][4] ?? 7)", "7"),
        ("show([1][4] ?? [2][0] ?? 7)", "2"),
        ("show(([1][4] ?? [2][4]) ?? 7)", "7"),
        ("show([[1], [2]][1][3] ?? 7)", "7"),
        ("show(#{ \"a\": 1 }[\"b\"] ?? 7)", "7"),
    ] {
        assert_eq!(run(src).as_deref(), Ok(want), "{src}");
    }
}

#[test]
fn the_default_is_evaluated_only_when_needed() {
    let src = "let c = cell.new(0)\nfn d() = { cell.set(c, 1)\n 5 }\n\
               let a = [1][0] ?? d()\nlet before = cell.get(c)\nlet b = [1][3] ?? d()\n\
               show([a, before, b, cell.get(c)])";
    assert_eq!(run(src).as_deref(), Ok("[1, 0, 5, 1]"));
}

#[test]
fn everything_else_still_raises() {
    for src in [
        "[1, 2][5]",
        "(1, 2)[5] ?? 0",
        "\"ab\"[5] ?? \"\"",
        "[1, 2][\"a\"] ?? 0",
        "() ?? [1][4]",
        "[1][4] ?? [2][4]",
        "[[1]][4][0] ?? 0",
        "5[0] ?? 0",
    ] {
        assert!(run(src).is_err(), "{src}");
    }
}

#[test]
fn a_hot_function_answers_the_same() {
    let src = "fn at(xs, i) = xs[i] ?? 10\nlet mut n = 0\n\
               for i in 0..5000 { n = n + at([1, 2, 3], i % 5 - 1) }\nshow(n)";
    assert_eq!(run(src).as_deref(), Ok("26000"));
    let chain = "fn at(a, b, i) = a[i] ?? b[i] ?? 10\nlet mut n = 0\n\
                 for i in 0..5000 { n = n + at([1], [2, 3], i % 5) }\nshow(n)";
    assert_eq!(run(chain).as_deref(), Ok("34000"));
    let raises = "fn at(t, i) = t[i] ?? 10\nlet mut n = 0\n\
                  for i in 0..5000 { n = n + at((1, 2), i % 2) }\nat((1, 2), 7)";
    assert!(run(raises).is_err());
}
