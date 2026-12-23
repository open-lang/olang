// Counted loops whose indexes are proven in bounds, and the cases that
// must still check: a loop running past its list, a negative start, an
// inclusive end, a loop left early, nested loops, and Int arithmetic on
// the loop variable.
fn sum_to(xs, n) = {
    let mut s = 0
    for i in 0..n { s = s + xs[i] }
    s
}
fn sum_until_short(xs, n) = {
    let mut s = 0
    for i in 0..n {
        if i >= len(xs) => break
        s = s + xs[i]
    }
    s
}
fn sum_inclusive(xs, last) = {
    let mut s = 0
    for i in 0..=last { s = s + xs[i] * (i + 1) }
    s
}
fn squares(n) = {
    let mut out = map(0..n, (i) => 0)
    for i in 0..n { out = col.set(out, i, i * i) }
    out
}
fn grid_total(rows) = {
    let mut t = 0
    for i in 0..len(rows) {
        let row = rows[i]
        for j in 0..len(row) { t = t + row[j] * (i - j) }
    }
    t
}
fn pairs(xs) = {
    let mut t = 0
    for i in 0..len(xs) {
        for j in (i + 1)..len(xs) { t = t + xs[i] * xs[j] }
    }
    t
}
fn steps(start) = {
    let mut n = start
    let mut c = 0
    while n != 1 {
        if n % 2 == 0 => { n = n / 2 } else => { n = 3 * n + 1 }
        c = c + 1
    }
    c
}
fn matmul(a, b, n) = {
    let mut c = []
    for i in 0..n {
        let mut row = map(0..n, (j) => 0)
        for j in 0..n {
            let mut s = 0
            for k in 0..n { s = s + a[i][k] * b[k][j] }
            row = col.set(row, j, s)
        }
        c = c + [row]
    }
    c
}
fn column_sums(rows, width) = map(0..width, (j) => {
    let mut t = 0
    for k in 0..len(rows) {
        if j < len(rows[k]) => { t = t + rows[k][j] }
    }
    t
})
fn field_total(xs) = {
    let mut t = 0
    for i in 0..len(xs) { t = t + xs[i] }
    t
}
let xs = [3, 1, 4, 1, 5, 9, 2, 6]
println(sum_to(xs, 8))
println(sum_to(xs, 3))
println(sum_to(xs, 0))
println(sum_to(xs, -2))
println(sum_until_short(xs, 20))
println(sum_inclusive(xs, 7))
println(sum_inclusive(xs, 2))
println(squares(6))
println(grid_total([[1, 2, 3], [4, 5], [6, 7, 8, 9]]))
println(pairs(xs))
println(steps(27))
println(3 * 3074457345618258602 + 1)
println(-2 * 4611686018427387904)
println(map(0..5, (i) => i * 7 % 5 - 2))
println(matmul([[1, 2], [3, 4]], [[5, 6], [7, 8]], 2))
println(matmul([[1, 2, 3], [4, 5, 6], [7, 8, 9]], [[9, 8, 7], [6, 5, 4], [3, 2, 1]], 2))
println(column_sums([[1, 2, 3], [4, 5, 6], [7, 8, 9]], 3))
println(column_sums([[1, 2, 3], [4, 5], [6, 7, 8]], 3))
let record = #{ "xs": [5, 6, 7] }
println(field_total(record.xs))
// A loop's range is made once, whatever its body assigns.
fn shrinking(m) = {
    let mut n = m
    let mut t = 0.0
    let mut turns = 0
    for i in 0..n {
        n = n - 1
        t = t + to_float(i)
    }
    for i in 0..=m {
        for j in 0..turns { turns = turns + 1 }
        turns = turns + 1
        if turns > 40 => break
    }
    (n, t, turns)
}
println(shrinking(6))
