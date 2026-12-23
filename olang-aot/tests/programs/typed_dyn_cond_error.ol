// cond on a value whose kind at run time does not allow it.
fn num(b) = if b => 3 else => 2.5
fn flag(b) = if b => true else => "no"
println(1)
if flag(false) => println(1) else => println(2)
