// Negating a struct.
type Point = struct { x: Int, y: Int }
fn thing(n) = if n == 0 => Point { x: 1, y: 2 } else => n
println(-thing(1))
println(-thing(0))
