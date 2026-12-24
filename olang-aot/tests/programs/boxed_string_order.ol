// `<`, `<=`, `>` and `>=` on two strings, and on a string and another kind.
fn order(a, b) = [a < b, a <= b, a > b, a >= b]
let pairs = [
    ("a", "b"), ("b", "a"), ("a", "a"), ("", ""), ("", "a"), ("a", ""),
    ("ab", "abc"), ("abc", "ab"), ("Z", "a"), ("10", "9"), ("a\0", "a"),
    ("é", "z"), ("e\u{301}", "é"), ("日本", "日曜"), ("\u{ffff}", "😀"),
]
for (a, b) in pairs { println(order(a, b)) }

// one character at a time, as a scanner reads
fn is_digit(c) = c >= "0" && c <= "9"
fn is_letter(c) = (c >= "a" && c <= "z") || (c >= "A" && c <= "Z") || c == "_"
fn kind(c) = if is_digit(c) => "d" else if is_letter(c) => "l" else => "."
println(str.join(map(str.chars("let x_1 = 42 + Yé/:@[`{"), kind), ""))

// the operands are still whole after, and a condition takes the answer
let mut least = "~"
for w in ["pear", "fig", "apple", "quince", "banana"] { if w < least => { least = w } }
println(least)
println(sort(["b", "", "a", "B", "ab"]))

// nothing else is ordered against a string
for other in [1, 1.5, true, (), ["a"], #{ "a": 1 }] {
    println(attempt(() => order("a", other)))
    println(attempt(() => order(other, "a")))
}
