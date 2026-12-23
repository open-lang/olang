// A parameter whose declared kind the argument turns out not to be.
fn pick(b) = if b => 4 else => "four"
println(0)
fn twice(x: Int) = x * 2
println(twice(pick(true)))
println(twice(pick(false)))
