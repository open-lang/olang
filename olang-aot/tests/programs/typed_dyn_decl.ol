// Declared kinds hold for a value of several kinds when it turns out to
// be the declared one.
fn pick(b) = if b => 4 else => "four"
fn rec(b) = if b => {a: 1} else => 2.5
let n: Int = pick(true)
println(n + 1)
let s: String = pick(false)
println(s + "!")
let m: Map = rec(true)
println(m)
fn twice(x: Int) = x * 2
println(twice(pick(true)))
fn shout(b) -> String = pick(b)
println(shout(false))
let mut total = 0
for k in 1..4 {
    let v: Int = pick(true)
    total = total + v * k
}
println(total)
