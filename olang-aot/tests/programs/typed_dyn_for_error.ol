// for over a record.
fn seq(b) = if b => [1, 2] else => {a: 1}
println(0)
for x in seq(true) { println(x) }
for x in seq(false) { println(x) }
