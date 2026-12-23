let m = #{ "zeta": 1, "alpha": 2 } |> map_set("mid", 3) |> map_set("zeta", 9)
println(m)
let r = map_remove(m, "zeta")
println(r)
println(map_set(r, "zeta", 1))
println(map_remove(r, "nope"))
let n = #{ 1: 2.5, 2: 3.0 }
println(n)
println(map_get(n, 1))
println(n[2])
println(map_get(n, 7))
println({a: 1, b: 2} == {b: 2, a: 1})
println({a: 1} == {a: 1.0})
println({ a: 1, s: "x\ty\u{1}\"\\" })
println({ p: { q: [1.5, 2.5] }, m: #{"k": "v"} })
let e = #{}
println(e)
println(map_len(m))
println(map_keys(m))
println(map_values(m))
let o = { x: 1 }
println(o.y)
println(`${o} ${m}`)
println(to_string(o))
println(m.alpha)
println(m.zz)
println(m.zz ?? 5)
println(m.alpha ?? 5)
println(map_get_or(m, "q", 7))
println(map_has_key(m, "alpha"))
let p = { ...o, y: 2.5, x: 7 }
println(p)
println(#{ ...m, "new": 4, "alpha": 0 })
println([p, p])
println(o == p)
println(#{"a": [1]} == #{"a": [1]})
println(#{"a": 1, "b": 2} == #{"b": 2, "a": 1})
println(m.alpha == 2)
println(m.zz == ())
println(m.alpha + 10)
let s = #{ "name": "ada" }
println(s.name)
println(s.who)
println([s.name, s.who])
println(map_get(m, true))
println(map_set(m, true, 2))
let mut cnt = #{}
for w in ["a", "b", "a", "c", "a"] {
    cnt = map_set(cnt, w, (cnt[w] ?? 0) + 1)
}
println(cnt)
for (k, v) in entries(cnt) { println(`${k}=${v}`) }
for (_k, v) in entries(cnt) { print(v) }
println("")
let nest = #{ "pp": #{ "cur": 3 } }
println(nest.pp.cur)
println(nest.qq.cur)
println(nest.pp.zz ?? 0)
let t = if map_has_key(cnt, "a") => map_get(cnt, "a") else => 0
println(t * 2)
fn tally(words) = {
    let mut m = #{}
    for w in words {
        m = map_set(m, w, map_get_or(m, w, 0) + 1)
    }
    m
}
let counts = tally(["x", "y", "x", "z", "x", "y"])
println(counts)
println(map_keys(counts))
let mut squares = #{}
for i in 1..=5 { squares = map_set(squares, i, to_float(i * i) / 2.0) }
println(squares)
println(squares[3])
println(squares[3] ?? 0.0)
println(map_has_key(squares, 6))
squares = map_remove(squares, 1)
squares = map_remove(squares, 4)
println(squares)
let mut grow = #{}
for i in 0..1000 { grow = map_set(grow, "k" + to_string(i), i) }
for i in 0..990 { grow = map_remove(grow, "k" + to_string(i)) }
println(grow)
let quoted = #{ "a\"b": "line\nnext", "tab": "\t" }
println(quoted)
println(map_values(quoted))
