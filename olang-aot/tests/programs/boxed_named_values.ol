// Named arguments to a function held in a value: any order, defaults
// filled in, and the run's errors.
let boxed_marker = 0..3
fn area(width, height = 2, unit = "cm") = `${width} by ${height} ${unit}`
let held = area
println(held(height: 5, width: 3))
println(held(3, unit: "mm"))
println([area][0](unit: "m", width: 1))
let scale = (value, by = 10) => value * by
println([scale(by: 3, value: 2), scale(value: 2)])
fn apply(f) = f(b: 1, a: 10)
println(apply((a, b) => a - b))
println(apply((b, a) => a - b))
fn outer(n) = { fn inner(first, second) = first - second - n
  let f = inner
  f(second: 1, first: 9) }
println(outer(3))
println(attempt(() => held(3, depth: 1)))
println(attempt(() => held(3, width: 1)))
println(attempt(() => held(height: 1)))
println(attempt(() => held()))
println(attempt(() => held(1, 2, 3, 4)))
