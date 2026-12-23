// not on a value whose kind at run time does not allow it.
fn flag(b) = if b => true else => 1
println(!flag(true))
println(!flag(false))
