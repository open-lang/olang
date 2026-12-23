// The sum overflows before the index runs past the list: olang names the
// sum, though the index is what stops the stretch.
fn add_up(xs, at) = {
    let mut s = 1e308
    let mut k = 0
    for i in 0..len(at) {
        s = s + xs[at[i]] * 1e308
        k = k + 1
    }
    s
}
println(add_up([0.1, 0.2], [0, 1, 0]))
println(add_up([0.5, 0.9], [0, 1, 0, 9]))
