// An error in a lambda that is one expression, given to `any`, is placed
// at the statement that called `any`, and the call stack ends there. The
// lambda given to `map` keeps its frame.
fn at(xs, i) = xs[i]
fn has_big(xs) = any([0, 1, 2], (j) => at(xs, j + 2) > 9)
fn rows(xs, n) = {
    let first = 1
    map(0..n, (i) => all([i, first], (k) => has_big(xs)))
}
println(rows([1, 2, 30, 4, 5], 2))
println(rows([1, 2, 3], 2))
