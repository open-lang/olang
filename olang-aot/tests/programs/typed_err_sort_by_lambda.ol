// With statements of its own the lambda keeps its frame and its place.
fn sorted(xs, ks) = col.sort_by(ks, (k) => {
    let twice = k * 2
    xs[twice]
})
fn both(xs) = find(sorted(xs, [1, 0]), (k) => sorted(xs, [k, 2]) == [])
println(both([3, 2, 1]))
