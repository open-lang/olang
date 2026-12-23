//! What a `Result`'s sides are declared as holds for a tuple, a literal, a
//! union and an alias as it does for a plain type, and an annotation may
//! name a type olang itself makes (`Channel`, `Date`): on every tier.

use std::process::Command;

const TIERS: [&[&str]; 3] = [&["--no-ovm"], &["--ovm-tier=1"], &[]];

/// Runs `src` on each tier and gives the output they agree on.
fn run(tag: &str, src: &str) -> String {
    let dir = std::env::temp_dir().join(format!("olang_payload_{}_{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.ol");
    std::fs::write(&file, src).unwrap();
    let outs: Vec<String> = TIERS
        .iter()
        .map(|tier| {
            let out = Command::new(env!("CARGO_BIN_EXE_olang"))
                .args(*tier)
                .arg(&file)
                .env("OLANG_HOME", dir.join(".home"))
                .output()
                .expect("run olang");
            assert!(
                out.status.success(),
                "{tier:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        outs.iter().all(|o| *o == outs[0]),
        "tiers differ: {outs:#?}"
    );
    outs[0].clone()
}

#[test]
fn a_result_side_takes_a_tuple_a_literal_and_an_alias() {
    let out = run(
        "ok",
        r#"type Pair = (Int, Int)
type Mode = "read" | "write"
fn tuple() -> Result<(Int, Int), String> = Ok((1, 2))
fn alias() -> Result<Pair, String> = Ok((3, 4))
fn mode(m) -> Result<Mode, String> = Ok(m)
fn one() -> Result<"a", String> = Ok("a")
fn number() -> Result<1 | 2, String> = Ok(2)
fn failed() -> Result<Int, (Int, String)> = Err((1, "x"))
fn maybe(x) -> Result<(Int, Int) | (), String> = Ok(x)
fn either(x: Result<(Int, Int), String> | Int) = x
fn nested() -> Result<Result<(Int, Int), String>, String> = Ok(Ok((5, 6)))
println(show([tuple(), alias(), mode("write"), one(), number(), failed()]))
println(show([maybe((1, 2)), maybe(()), either(Ok((1, 2))), either(3), nested()]))
fn hot(n) = fold(range(0, n), 0, (acc, i) => { let (_, b) = unwrap(tuple()); acc + b })
println(hot(400))
"#,
    );
    assert_eq!(
        out,
        "[Ok((1, 2)), Ok((3, 4)), Ok(\"write\"), Ok(\"a\"), Ok(2), Err((1, \"x\"))]\n\
         [Ok((1, 2)), Ok(()), Ok((1, 2)), 3, Ok(Ok((5, 6)))]\n\
         800\n"
    );
}

#[test]
fn a_wrong_payload_is_still_refused() {
    let out = run(
        "wrong",
        r#"fn said(f) = match attempt(f) { Ok(v) => println("took " + show(v)), Err(e) => println(show(e)) }
fn pair(x) -> Result<(Int, Int), String> = Ok(x)
fn mode(m) -> Result<"a" | "b", String> = Ok(m)
fn plain(x) -> Result<Int, String> = Ok(x)
fn bare(x: "a") = x
fn tuple(x: (Int, Int)) = x
said(() => pair((1, 2, 3)))
said(() => pair(1))
said(() => mode("c"))
said(() => mode(1))
said(() => plain("x"))
said(() => bare(Ok("a")))
said(() => tuple(Ok((1, 2))))
"#,
    );
    let want = [
        "expects Result<(Int, Int), String>, got Ok(a 3-tuple)",
        "expects Result<(Int, Int), String>, got Ok(Int)",
        "expects Result<\"a\" | \"b\", String>, got Ok(\"c\")",
        "expects Result<\"a\" | \"b\", String>, got Ok(1)",
        "expects Result<Int, String>, got Ok(String)",
        "expects \"a\", got Result",
        "expects (Int, Int), got Result",
    ];
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), want.len(), "{out}");
    for (line, want) in lines.iter().zip(want) {
        assert!(line.contains(want), "{line}\n  wants {want}");
    }
}

#[test]
fn a_type_olang_makes_is_known() {
    let out = run(
        "handles",
        r#"fn said(f) = match attempt(f) { Ok(v) => println("took it"), Err(e) => println(show(e)) }
fn send(c: Channel) = 1
fn day(d: Date) = 1
fn odd(x: Widget) = 1
said(() => send(chan.new()))
said(() => send(3))
said(() => day(3))
said(() => odd(3))
"#,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "took it", "{out}");
    assert!(lines[1].contains("expects Channel, got Int"), "{out}");
    assert!(lines[2].contains("expects Date, got Int"), "{out}");
    assert!(lines[3].contains("names unknown type 'Widget'"), "{out}");
}

#[test]
fn a_nested_generic_functions_type_parameter_is_not_checked() {
    let out = run(
        "nested",
        r#"fn plain(n) = {
    fn put<T>(x: T) -> T = x
    put(n)
}
fn capturing(n, k) = {
    fn both<T>(x: T, y: List<T>) -> Result<T, String> = if k > 0 => Ok(x) else => Ok(y[0])
    both(n, [n])
}
fn escaping(k) = {
    fn keep<T>(x: T) -> T = if k > 0 => x else => x
    keep
}
println(show([plain(3), plain("a"), capturing(3, 1), capturing("a", 0)]))
println(show(map([1, 2], escaping(1))))
println(fold(range(0, 400), 0, (acc, i) => acc + plain(i)))
fn wrong() = {
    fn put<T>(x: T, n: Int) -> T = x
    put(1, "s")
}
match attempt(wrong) { Ok(_) => println("unchecked"), Err(e) => println(show(e)) }
println(show(bytes.get_u16(bytes.from_list([1, 2]), 0)))
println(show(bytes.get_u16(bytes.from_list([1, 2]), 0, "be")))
"#,
    );
    assert_eq!(
        out,
        "[3, \"a\", Ok(3), Ok(\"a\")]\n[1, 2]\n79800\n\
         parameter 'n' of put expects Int, got String\n513\n258\n"
    );
}
