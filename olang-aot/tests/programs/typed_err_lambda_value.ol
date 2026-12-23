// A lambda with an expression body, called as a value from a function
// with statements: its error is placed at the statement that called it.
fn apply(f, x) = {
    let y = x + 1
    f(y)
}
println(apply((v) => 10 / v, 1))
println(apply((v) => 10 / v, -1))
