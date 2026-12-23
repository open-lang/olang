let f = 2.0
let i = 3
println([f == 2, 2 == f, f != 2, 2.5 == 2, f == 2.0, f != 2.5, i + f, f + i, i - f, f - i, i * f, f * i])
println([0.1 + 1, 1 - 0.5, 3 * 1.5, 4611686018427387904 == 4611686018427387904.0])
println(attempt(() => 1e308 * 10))
let xs = [1.5, 2.0, 3, "s", ()]
let ys = [1.5, 2.5, 3.0, "s", ()]
let r = { w: 2.5, n: 4, name: "r" }
let m = #{ "w": 2.5 }
let mut same = []
for i in 0..5 { same = same + [xs[i] == ys[i]] }
println(same, xs[0] + ys[1], xs[1] * r.w, r.w - xs[0], r.w > xs[2], xs[2] < r.n, r.name == ys[3], m.w == r.w)
println(xs[0] < 2, 3 >= ys[2], r.n <= 4.0, 2.0 / r.w, xs[4] == ys[4], r.missing == ())
println(attempt(() => xs[9] + 1))
println(attempt(() => xs[3] + r.w))
println(attempt(() => r.w / 0.0))
for i in 3..=1 { println("never") }
for i in 2..=3 { println(i) }
let pair = (2.5, "b")
println(pair[0], pair[1], pair[0] * 2, attempt(() => pair[2]))
let mut grown = []
for i in 0..4 { grown = grown + [i * i] }
let shared = grown
grown = grown + [99]
println(grown, shared)
let mut text = "a"
text = text + "b"
println(text, attempt(() => { let mut q = [1]; q = q + 2; q }))
let small_min = -4611686018427387904
println([-7 % 3, 7 % -3, -7 / 2, 7 / 2, i / 3, i % 2, small_min / -1, small_min % -1, 7.5 % 2.0, 7 / 2.0])
println(attempt(() => i / 0), attempt(() => i % 0))
