// neg on a value whose kind at run time does not allow it.
fn val(b) = if b => 3 else => "three"
println(-val(true))
println(-val(false))
