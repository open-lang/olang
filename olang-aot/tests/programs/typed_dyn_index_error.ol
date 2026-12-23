// Indexing a value whose kind does not index.
fn seq(b) = if b => [1, 2] else => 3
println(0)
println(seq(true)[0])
println(seq(false)[0])
