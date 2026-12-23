// Numeric functions that run as typed code, for boxed_last_error.ol.
fn pick(xs: [Int], i: Int) -> Int = {
    let at = i + 5
    xs[at]
}
share fn through(xs: [Int], i: Int) -> Int = {
    let n = pick(xs, i)
    n + 1
}
fn short(xs: [Int], i: Int) -> Int = xs[i]
fn between(xs: [Int], i: Int) -> Int = 1 + short(xs, i)
share fn shorter(xs: [Int], i: Int) -> Int = {
    let n = 2
    n + between(xs, i)
}
