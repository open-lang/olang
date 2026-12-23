// The stretch is thrown away: the failing operation is in the nested loop
// of a later turn, after both lists and the counter were written, and the
// value it makes is lost again by a division.
fn grow(xs, n) = {
    let mut ys = xs
    let mut hits = 0
    let mut t = 0.0
    while hits < n {
        for i in 0..len(ys) {
            let big = ys[i] *
                ys[i]
            t = t + 1.0 / big
            ys[i] = ys[i] * 1.01
        }
        hits = hits + 1
    }
    t
}
println(grow([2.0, 3.0, 5.0], 5000))
println(grow([2.0, 3.0, 5.0], 1000000))
