// `find` and `col.sort_by` in functions that end before the error leave
// nothing behind for the report: the call of `at` from `map` is listed.
fn at(xs, i) = xs[i]
fn sorted(xs, ks) = col.sort_by(ks, (k) => at(xs, k))
fn last_of(xs) = {
    let ks = sorted(xs, [2, 0, 1])
    let found = find(ks, (k) => at(xs, k) > 1)
    println(ks)
    println(found)
    map([1, 2, 3], (k) => at(xs, k))
}
println(last_of([3, 2, 1]))
