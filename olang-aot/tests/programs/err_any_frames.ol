// `any` fails at the statement that called it: no frame past `outer`'s,
// for neither lambda nor what they call has a statement.
let boxed_marker = 0..3
let xs = [0, 1, 2]
fn at(i) = xs[i]
fn inner(k) = map(xs, (j) => at(j + k))
fn outer() = {
  let r = any(xs, (k) => len(inner(k)) > 9)
  r
}
println(map([1], (x) => outer()))
