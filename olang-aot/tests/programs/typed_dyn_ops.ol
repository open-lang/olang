// Operations on a value of several kinds that hold for some of them:
// negation, `!`, conditions and `??`, decided by the kind it turns out to be.
fn num(b) = if b => 3 else => 2.5
fn flag(b) = if b => true else => "no"
fn maybe(n) = if n == 0 => () else => n * 10
fn several(n) = if n == 0 => () else => if n == 1 => "one" else => n

println(-num(true))
println(-num(false))
let mut total = num(true)
for k in 0..4 { total = -total + k }
println(total)
println(!flag(true))
if flag(true) => println("taken") else => println("not taken")
let mut on = flag(true)
let mut turns = 0
while on {
    turns = turns + 1
    on = if turns < 3 => flag(true) else => false
}
println(turns)
println(maybe(0) ?? 7)
println(maybe(4) ?? 7)
println(maybe(0) ?? "none")
println(maybe(2) ?? "none")
for n in 0..3 { println(several(n) ?? "nothing") }
let picked = several(1) ?? 0
println(picked == "one")
println(several(2) ?? 0)
