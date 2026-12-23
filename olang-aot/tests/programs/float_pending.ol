fn spread(a: Float, b: Float) -> Float = {
    let x = a * b
    let y = a + 1.0
    let z = y * 2.0 - x
    if z > 0.0 => z else => 0.0 - z
}
fn walk(xs: List, n: Int) -> Float = {
    let mut ys = xs
    let mut total = 0.0
    for i in 0..n {
        let k = i % len(xs)
        let step = ys[k] * 1.5
        let back = step - ys[k]
        ys[k] = back / 2.0
        total = total + back
    }
    total
}
fn decay(start: Float, steps: Int) -> Float = {
    let mut v = start
    let mut i = 0
    while i < steps {
        let next = v * 0.5
        let unused = next * next
        v = next + 0.25
        i = i + 1
        if v < 0.3 => { break }
    }
    v
}
println(spread(3.0, 4.0))
println(spread(-2.5, 1e10))
println(walk([1.0, 2.0, 3.0], 10))
println(decay(100.0, 50))
