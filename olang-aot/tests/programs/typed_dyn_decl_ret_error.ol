// A result whose declared kind it turns out not to be.
fn pick(b) = if b => 4 else => "four"
println(0)
fn count(b) -> Int = pick(b)
println(count(true))
println(count(false))
