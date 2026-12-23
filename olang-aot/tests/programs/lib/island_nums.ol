share let SCALE = 2
fn bigger(a, b) = if a > b => a else => b
share fn scaled(n: Int, xs: [Float], factor: Int | Float, out: [Float]) = {
    let mut ys = out
    for i in 0..n { ys = col.set(ys, i, bigger(xs[i] * factor * SCALE, 0.0)) }
    ys
}
share fn total(n: Int, xs: [Int]) = {
    let mut t = 0
    for i in 0..n { t = t + xs[i] }
    t
}
share fn pick(xs: [Float], i: Int) = xs[i]
