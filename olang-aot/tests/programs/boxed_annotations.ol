type Point = struct { x: Int, y: Int }

fn area(w: Int, h: Int) -> Int = w * h
fn label(p: Point, suffix: String = "!") -> String = to_string(p.x) + suffix
fn wrong(n) -> String = n * 2
fn pick(kind: "a" | "b") = kind
fn either(v: Int | String) = v
fn apply(f: (Int) -> Int, v: Int) = f(v)

println(area(3, 4))
println(label(Point { x: 5, y: 6 }, "?"))
println(attempt(() => area("3", 4)))
println(attempt(() => area(3, 4.0)))
println(attempt(() => wrong(2)))
println(pick("a"))
println(attempt(() => pick("c")))
println(either(1), either("s"))
println(attempt(() => either(1.5)))
println(apply((x) => x + 1, 2))
println(attempt(() => apply((x, y) => x, 2)))
let typed = (a: Int, b: Int) => a + b
println(typed(1, 2))
println(attempt(() => typed(1, "2")))
println(attempt(() => label(3)))
type Row = { a: Int }
type Ints = [Int]
type Id = Int | String
fn row() -> Row = { a: 1 }
fn ints(r: Row) -> Ints = [r.a]
fn id(v: Id) -> Id = v
println(row(), ints({ a: 2 }), id(3))
println(attempt(() => id(1.5)))
let checked: Int = 3
let (lo, hi): (Int, Int) = (1, 2)
fn as_text(v) = {
    let s: String = v
    s
}
println(checked, lo + hi, as_text("ok"))
println(attempt(() => as_text(5)))
println(attempt(() => { let n: Id = 1.5; n }))
trait Describe {
    fn describe(self) -> String
}
impl Describe for Point {
    fn describe(self) -> String = "P" + to_string(self.x)
}
fn shown<T: Describe>(v: T) -> String = describe(v)
println(attempt(() => shown(3)))
println(shown(Point { x: 1, y: 2 }))
