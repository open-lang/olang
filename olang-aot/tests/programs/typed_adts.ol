// Tuples, declared structs and enums, Results, `?` and `match`, compiled typed.
type Point = struct { x: Int, y: Int }
type Shape = enum { Circle(Float), Rect(Float, Float), Empty }

fn area(s) = match s {
    Circle(r) => r * r * 3.0,
    Rect(w, h) => w * h,
    Empty => 0.0,
}

fn half(n) = if n % 2 == 0 => Ok(n / 2) else => Err(`odd: ${n}`)

fn quarter(n) = {
    let h = half(n)?
    half(h)
}

fn describe(r) = match r {
    Ok(v) if v > 1 => `big ${v}`,
    Ok(v) => `small ${v}`,
    Err(e) => `failed: ${e}`,
}

fn swap(pair) = {
    let (a, b) = pair
    (b, a)
}

fn shift(p: Point, dx) = Point { x: p.x + dx, y: p.y }

fn classify(n) = match n {
    0 => "zero",
    1 | 2 | 3 => "few",
    4..10 => "some",
    _ => "many",
}

fn head_rest(xs) = match xs {
    [] => "empty",
    [only] => `one: ${only}`,
    [first, ...rest] => `first ${first}, ${len(rest)} more`,
}

let t = (1, "a", 2.5)
println(t)
println(t[0] + 1)
println(t[1])
println(len(t))
let (n, s, f) = t
println(`${n} ${s} ${f}`)
println(swap((1, "one")))
println(t == (1, "a", 2.5))
println(t == (1, "a", 3.5))

let p = Point { y: 2, x: 1 }
println(p)
println(p.x + p.y)
let q = shift(p, 10)
println(q)
println(q == Point { x: 11, y: 2 })
println(p == q)
let Point { x, y } = q
println(x * y)
println(match q { Point { x: 11, y } => y, _ => -1 })

let shapes = [Circle(1.0), Rect(2.0, 3.0), Empty, Circle(0.5)]
println(shapes)
let mut total = 0.0
for sh in shapes {
    total = total + area(sh)
}
println(total)
println(Circle(1.0) == Circle(1.0))
println(Circle(1.0) == Empty)
println(Empty == Empty)

println(half(4))
println(half(3))
println(quarter(8))
println(quarter(6))
println(quarter(5))
println(describe(quarter(8)))
println(describe(quarter(4)))
println(describe(quarter(6)))
println(Ok(1) == Ok(1))
println(half(3) == Err("odd: 3"))

for k in [0, 2, 5, 12] {
    println(classify(k))
}
println(head_rest([]))
println(head_rest([7]))
println(head_rest([7, 8, 9]))

let pairs = [(1, "a"), (2, "b")]
for (k, v) in pairs {
    println(`${k}=${v}`)
}
println(match (3, true) { (3, false) => "no", (3, true) => "yes", _ => "other" })
