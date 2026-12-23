// A loop over a Range at the top level lists no frames, and has the place.
let boxed_marker = 0..3
fn at(xs, i) = {
  let x = xs[i]
  x
}
println(attempt(() => map(0..3, (k) => at([1, 2], k))))
println(map(0..3, (k) => at([1, 2], k)))
