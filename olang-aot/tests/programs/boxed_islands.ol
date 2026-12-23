// Typed islands: a module of annotated numeric functions runs as typed
// code when its arguments are of the declared kinds, and boxed otherwise.
use lib.island_nums { scaled, total, pick }
let xs = [1.0, -2.0, 3.5]
println(scaled(3, xs, 2.0, [0.0, 0.0, 0.0]))
println(scaled(3, xs, 3, [0.0, 0.0, 0.0]))
println(scaled(2, [1, 2], 1.0, [0.0, 0.0]))
println(total(4, [1, 2, 3, 4]), total(2, [1.5, 2]))
println(pick(xs, 1), attempt(() => pick(xs, 7)))
let mut acc = [0.0, 0.0, 0.0]
for k in 0..3 { acc = scaled(3, xs, 1.0 + k, acc) }
println(acc)
println(attempt(() => scaled(3, [1e308, 0.0, 0.0], 10.0, [0.0, 0.0, 0.0])))
