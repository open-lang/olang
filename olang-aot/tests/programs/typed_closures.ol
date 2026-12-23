// Lambdas as values: closures capturing values, passed, returned and
// called, and map/filter/fold over typed lists, compiled typed.
fn adder(k) = (x) => x + k
fn twice(f, x) = f(f(x))
fn compose(f, g) = (x) => g(f(x))
fn square(x) = x * x
fn apply_all(fs, x) = fold(fs, x, (acc, f) => f(acc))

let add3 = adder(3)
println(add3(4))
println(twice(add3, 10))
println(twice((s) => s + "!", "hi"))
let inc_then_square = compose(adder(1), square)
println(inc_then_square(4))
println(apply_all([adder(1), adder(2), adder(3)], 0))

let xs = [1, 2, 3, 4, 5, 6]
println(map(xs, (x) => x * 10))
println(xs |> filter((x) => x % 2 == 0))
println(fold(xs, 0, (acc, x) => acc + x))
println(fold(xs, 0.5, (acc, x) => acc + to_float(x)))
println(map(xs, square))
let scale = 2.5
println(xs |> map((x) => to_float(x) * scale) |> filter((f) => f > 5.0))
let words = ["apple", "fig", "banana"]
println(map(words, (w) => len(w)))
println(fold(words, "", (acc, w) => acc + w + ";"))
println(map([[1, 2], [3]], (row) => map(row, (v) => v + len(row))))
let pts = [{ x: 1, y: 2 }, { x: 3, y: 4 }]
println(map(pts, (p) => p.x * p.y))
println(filter([], (x) => x > 1))
println(map([], (x) => x + 1))

fn sum_by(items, key) = fold(items, 0, (acc, it) => acc + key(it))
println(sum_by(pts, (p) => p.y))

let n = 1000000
let t = fold(map(map(0..n, (i) => i), (i) => i % 7), 0, (a, b) => a + b)
println(t)
// Captures are values taken when the lambda is made.
let mut fs = []
for i in 0..3 {
    fs = fs + [(x) => x + i * 100]
}
println(map(fs, (f) => f(1)))
fn shadowed() = {
    let k = 1
    let f = (x) => x + k
    let k = 50
    f(k)
}
println(shadowed())
fn greeter(name) = {
    let parts = [name, "!"]
    (greeting) => greeting + " " + parts[0] + parts[1]
}
let hi = greeter("Ola")
println(hi("hello"))
fn outer(a) = (b) => (c) => a * 100 + b * 10 + c
println(outer(1)(2)(3))
let fact = (n) => if n < 2 => 1 else => n * fact(n - 1)
println(fact(10))
println(fold([1, 2, 3], [], (acc, x) => acc + [x * x]))
println(map(["a", "bb", "ccc"], (s) => { name: s, size: len(s) }))
println(filter(["a", "bb", "ccc"], (s) => len(s) != 2))
let apply = (f, v) => f(v)
println(apply(square, 7))
println([3, 1, 2] |> map((x) => x * 2) |> fold(0, (a, b) => a * 10 + b))
