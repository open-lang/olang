// Indexing, fields, len and `for` on a value of several kinds, each done
// as for the kind it turns out to be, with olang's odd cases: a string
// indexes and iterates by character, a record indexed by a number and a
// field of () give ().
fn seq(n) = if n == 0 => [10, 20, 30] else => if n == 1 => "héllo" else => (7, 8)
fn holder(n) = if n == 0 => {a: 1, b: "two"} else => if n == 1 => () else => #{"a": 5}
for n in 0..3 {
    let s = seq(n)
    println(s[1])
    println(len(s))
    if n < 2 => {
        for x in s { print(x) print(" ") }
        println("")
    }
}
for n in 0..3 {
    let h = holder(n)
    println(h.a)
}
fn rec_or_list(b) = if b => {a: 1} else => [4, 5]
println(rec_or_list(true)[0])
println(rec_or_list(false)[0])
let words = ["ab", "c"]
let mut total = 0
for w in words { for ch in w { total = total + 1 } }
println(total)
println("héllo"[1])
fn flag(n) = if n == 0 => true else => if n == 1 => false else => "x"
println(flag(0) && true)
println(flag(1) && true)
println(flag(1) || flag(0))
println(true && flag(0))
println(false || flag(1))
println(false && flag(2))
println(true || flag(2))
fn pair(b) = if b => (1, 2) else => [3]
for x in pair(true) { println(x) }
println(false || len(pair(false)) == 1)
