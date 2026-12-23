// The call stack is this error's, though one with the same text was
// caught before it.
println([1, "a"])
let xs = [1]
fn caught() = xs[5]
println(attempt(() => map(xs, (x) => caught())))
fn uncaught() = xs[5]
println(uncaught())
