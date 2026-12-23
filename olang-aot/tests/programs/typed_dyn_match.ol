// Patterns against a value of several kinds: each pattern is tried against
// the kind the value turns out to be, strictly (2 does not match 2.0).
fn pick(n) = if n == 0 => 2.0 else => if n == 1 => 2 else => if n == 2 => "two" else => if n == 3 => [2, 3] else => if n == 4 => () else => [7]
for n in 0..6 {
    let d = match pick(n) {
        2 => "int two",
        "two" => "string two",
        [a, b] => "pair " + to_string(a + b),
        [x, ...rest] => `list from ${x}, ${len(rest)} more`,
        () => "unit",
        other => "other " + to_string(other),
    }
    println(d)
}
fn flag(n) = if n > 1 => true else => n
for n in 0..4 {
    match flag(n) {
        true => println("yes"),
        0 | 1 => println("small " + to_string(n)),
        _ => println("else"),
    }
}
let r = match pick(3) {
    [a, ...more] => a * 10 + len(more),
    _ => 0,
}
println(r)
