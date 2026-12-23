// Loops whose Float checks wait until a stretch of iterations ends:
// sums, lists updated from their own values, lists put back when a
// stretch is thrown away, branches on Floats, long and nested loops.
fn dot(a, b, n) = {
    let mut s = 0.0
    for i in 0..n { s = s + a[i] * b[i] }
    s
}
fn pull(x0, v0, steps) = {
    let mut x = x0
    let mut v = v0
    let mut k = 0
    while k < steps {
        for i in 0..len(x) {
            for j in (i + 1)..len(x) {
                let d = x[i] - x[j]
                let f = 0.01 / (d * d * math.sqrt(d * d + 0.5))
                v = col.set(v, i, v[i] - d * f)
                v = col.set(v, j, v[j] + d * f)
            }
        }
        for i in 0..len(x) { x[i] = x[i] + 0.01 * v[i] }
        k = k + 1
    }
    (x, v, k)
}
fn nearest(xs, cs) = {
    let mut counts = [0, 0, 0]
    let mut moved = 0.0
    for i in 0..len(xs) {
        let mut best = 0
        let mut least = 1e9
        for c in 0..len(cs) {
            let d = (xs[i] - cs[c]) * (xs[i] - cs[c])
            if d < least => { least = d; best = c }
        }
        counts[best] = counts[best] + 1
        moved = moved + math.sqrt(least)
    }
    (counts, moved)
}
// The index list sends one read past `xs` only when `stop` says so; the
// loop may end a stretch at any turn.
fn gather(xs, at, n) = {
    let mut total = 0.0
    let mut seen = [0.0, 0.0]
    let mut k = 0
    while k < n && total < 50000.0 {
        for j in 0..=1 {
            seen[j] = seen[j] + xs[at[(k + j) % len(at)]]
        }
        total = total + (if k % 3 == 0 => seen[0] * 0.5 else => 0.25)
        k = k + 1
    }
    (total, seen, k)
}
// A nested loop longer than a stretch allows: the checked loop takes over.
fn long_nest(n) = {
    let mut s = 0.0
    for i in 0..2 { for j in 0..n { s = s + to_float(j % 7) * 0.5 } }
    s
}
let a = map(0..10000, (i) => to_float(i % 13) * 0.25)
let b = map(0..10000, (i) => to_float(i % 7) - 3.0)
println(dot(a, b, 10000))
println(dot(a, b, 4096))
println(dot(a, b, 4097))
println(dot(a, b, 0))
println(pull([0.0, 1.0, 2.5, -4.0], [0.0, 0.1, 0.0, 0.0], 5000))
println(nearest(map(0..100, (i) => to_float(i % 10)), [1.0, 4.5, 8.0]))
println(gather([1.5, 2.5, -0.5], [0, 2, 1, 1], 9000))
println(gather([1.5, 2.5, -0.5], [0, 2, 1, 1], 5))
println(long_nest(5000))
let mut top = 1.0
for i in 1..=20 { top = top * to_float(i) * 0.5 }
println(top)
