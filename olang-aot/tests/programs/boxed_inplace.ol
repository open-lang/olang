fn fill(n) = {
    let mut xs = map(range(0, n), (i) => 0)
    for i in 0..n { xs = col.set(xs, i, i * 2) }
    let mut ys = xs
    ys = col.set(ys, 0, 99)
    xs = col.swap(xs, 0, n - 1)
    let mut zs = [1, 2, 3]
    zs[1] = 20
    println(match attempt(() => { let mut q = [1]; q = col.set(q, 5, 0); q }) { Ok(v) => show(v), Err(e) => show(e) })
    println(match attempt(() => { let mut q = [1]; q[3] = 0; q }) { Ok(v) => show(v), Err(e) => show(e) })
    (xs[0], xs[n - 1], ys[0], ys[1], zs, len(xs))
}
println(fill(1000))
