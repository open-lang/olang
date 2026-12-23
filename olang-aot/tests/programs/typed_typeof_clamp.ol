// typeof, clamp and unwrap_or in typed code.
type Point = struct { x: Int, y: Int }
type Shape = enum { Circle(Float), Empty }

fn half(n) = if n % 2 == 0 => Ok(n / 2) else => Err(`odd: ${n}`)
fn either(n) = if n > 0 => n else => "none"
fn pick(m, k) = m[k]

println(typeof(1))
println(typeof(1.5))
println(typeof("s"))
println(typeof(true))
println(typeof(()))
println(typeof([1, 2]))
println(typeof(#{ "a": 1 }))
println(typeof({ a: 1 }))
println(typeof((1, "a")))
println(typeof(half(2)))
println(typeof(Point { x: 1, y: 2 }))
println(typeof(Circle(1.0)))
println(typeof(Empty))
println(typeof((x) => x + 1))
println(typeof(either(3)))
println(typeof(either(-3)))
let m = #{ "a": 1 }
println(typeof(pick(m, "a")))
println(typeof(pick(m, "b")))
let mut v = 1
println(typeof(v))
v = 2

println(clamp(5, 1, 3))
println(clamp(-5, 1, 3))
println(clamp(2, 1, 3))
println(clamp(2, 5, 3))
println(clamp(2.5, 1.0, 2.0))
println(clamp(0.5, 1.0, 2.0))
println(clamp(7, 1.5, 2.5))
println(clamp(7.25, 1, 9))
println(clamp(-0.0, 0.0, 1.0))
println(clamp(0.0, -0.0, 1.0))

println(unwrap_or(half(4), 0))
println(unwrap_or(half(3), 0))
println(unwrap_or(half(3), "odd"))
println(unwrap_or(half(4), "odd"))
println(unwrap_or(Ok("yes"), "no"))
println(unwrap_or(Err(1), "no"))
let words = ["a", "b"]
println(unwrap_or(Ok(words), []))
println(unwrap_or(half(5), [7]))
