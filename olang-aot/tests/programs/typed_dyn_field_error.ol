// A field of a value that is not a record.
fn seq(b) = if b => {a: 1} else => "s"
println(0)
println(seq(true).a)
println(seq(false).a)
