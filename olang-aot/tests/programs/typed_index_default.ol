// `xs[i] ?? d` in typed code: the default for an item outside the list.
fn int_at(xs: [Int], i: Int) -> Int = xs[i] ?? -1
fn float_at(xs: [Float], i: Int) -> Float = xs[i] ?? 0.5
fn text_at(xs: [String], i: Int) -> String = xs[i] ?? "none"
fn row_at(xs: [[Int]], i: Int) -> [Int] = xs[i] ?? []
fn deep(xs: [[Int]], i: Int, j: Int) -> Int = xs[i][j] ?? 0
fn chain(a: [Int], b: [Int], i: Int) -> Int = a[i] ?? b[i] ?? 7
fn noisy(n: Int) -> Int = {
    println(`default ${n}`)
    n
}
fn lazy(xs: [Int], i: Int) -> Int = xs[i] ?? noisy(i)
fn total(xs: [Int]) -> Int = {
    let mut n = 0
    for i in 0..10 { n = n + (xs[i - 2] ?? 100) }
    n
}
fn joined(xs: [String]) -> String = {
    let mut out = ""
    for i in 0..4 { out = out + (xs[i] ?? "-") + (xs[i] ?? `m${i}`) }
    out
}
for i in [-1, 0, 2, 3] {
    println(int_at([1, 2, 3], i))
    println(float_at([1.5, 2.5, 3.5], i))
    println(text_at(["a", "b", "c"], i))
    println(row_at([[1], [2], [3]], i))
    println(chain([1], [4, 5, 6], i))
}
println(deep([[1, 2], [3]], 1, 0))
println(deep([[1, 2], [3]], 1, 1))
println(lazy([5], 0))
println(lazy([5], 1))
println(total([1, 2, 3]))
println(joined(["x", "y"]))
