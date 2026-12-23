// Boxed code: declared types, enums and patterns over them.
type Point = struct { x: Int, y: Int }
type Shape = enum { Circle(Float), Rect(Float, Float), Empty }
fn area(s) = match s {
    Circle(r) => 3.0 * r * r,
    Rect(w, h) => w * h,
    Empty => 0.0
}
let p = Point { x: 1, y: 2 }
println(p.x + p.y)
println(p)
let shapes = [Circle(1.0), Rect(2.0, 3.0), Empty]
for s in shapes { println(area(s)) }
let (a, b) = (5, 6)
println(a * b)
let [first, ...rest] = [1, 2, 3]
println(first)
println(rest)
let { x, y } = p
println(x - y)
trait Sized {
    fn size(self)
    fn describe(self) = "size " + to_string(self.size())
}
fn twice(v) = v * 2
impl Sized for Point {
    fn size(self) = twice(self.x + self.y)
}
type Line = struct { len: Int }
impl Sized for Line {
    fn size(self) = self.len
    fn describe(self, unit = "cm") = to_string(self.len) + unit
}
println(p.size())
println(p.describe())
println(Line { len: 4 }.describe())
println(map([p, Line { len: 7 }], (s) => s.size()))
