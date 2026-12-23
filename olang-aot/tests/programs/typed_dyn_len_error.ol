// len of a value whose kind has no length.
fn seq(b) = if b => [1, 2] else => 2.5
println(0)
println(len(seq(true)))
println(len(seq(false)))
