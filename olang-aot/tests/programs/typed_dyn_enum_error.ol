// Comparing an enum with a number.
type Shape = enum { Circle(Float), Square(Float) }
fn t(n) = if n == 0 => Circle(2.0) else => n
println(t(1) < 3)
println(t(0) < 3)
