// && on a value that is not a Bool.
fn seq(b) = if b => [1, 2] else => true
println(0)
fn side() = { println("side"); 5 }
println(seq(false) && true)
println(seq(true) && side())
