// Lists are values: a write never shows through another name.
let a = [1, 2, 3]
let mut b = a
b = col.set(b, 0, 9)
println(a[0])
println(b[0])
let mut xs = []
for i in 0..5 { xs = xs + [i * i] }
println(len(xs))
println(xs[4])
let mut total = 0
for x in xs { total = total + x }
println(total)
let squares = map(0..4, (i) => to_float(i) * 0.5)
println(squares[3])
let grid = map(0..3, (i) => map(0..3, (j) => i * 3 + j))
println(grid[2][1])
let mut g2 = grid
let row = col.set(g2[1], 1, 100)
g2 = col.set(g2, 1, row)
println(grid[1][1])
println(g2[1][1])
let both = a + b
println(len(both))
println(both[3])
let mut ys = col.filled(4, 2.5)
ys[2] = 7.25
println(ys[2])
println(ys[1])
let names = ["ada", "grace"]
let mut ns = names
ns = ns + ["edsger"]
println(len(names))
println(ns[2])
fn sum(xs) = {
    let mut s = 0.0
    for i in 0..len(xs) { s = s + xs[i] }
    s
}
println(sum([1.5, 2.5, 3.0]))
fn bump(xs) = {
    let mut out = xs
    out = col.set(out, 0, out[0] + 1)
    out
}
let orig = [10, 20]
let bumped = bump(orig)
println(orig[0])
println(bumped[0])
