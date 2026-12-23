// A value of several kinds where two are of one class (a list of Ints, a
// list of Strings), or a struct, an enum or a function.
type Point = struct { x: Int, y: Int }
type Shape = enum { Circle(Float), Square(Float) }
fn items(b) = if b => [1, 2] else => ["a", "b", "c"]
for b in [true, false] {
    let xs = items(b)
    println(xs)
    println(len(xs))
    println(xs[0])
    for x in xs { print(x) }
    println("")
}
fn thing(n) = if n == 0 => Point { x: 1, y: 2 } else => if n == 1 => Circle(1.5) else => n
for n in 0..3 {
    let t = thing(n)
    println(t)
    match t {
        Point { x, y } => println(x + y),
        Circle(r) => println(r * 2.0),
        Square(s) => println(s),
        k => println(k * 10),
    }
}
let mut acc = items(true)
acc = items(false)
println(acc)
