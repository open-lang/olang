fn step(p, dt) = { ...p, x: p.x + p.vx * dt, y: p.y + p.vy * dt }
fn make(i) = { x: to_float(i), y: 0.0, vx: 1.5, vy: -0.5, name: "p" + to_string(i), tags: ["a"] }
fn energy(p) = p.vx * p.vx + p.vy * p.vy
let mut ps = map(0..4, (i) => make(i))
for s in 0..3 {
    for i in 0..len(ps) {
        ps[i] = step(ps[i], 0.5)
    }
}
println(ps[0])
println(ps)
let mut q = make(9)
q = { ...q, name: q.name + "!", tags: q.tags + ["b"] }
q = { ...q, x: 100.0 }
println(q)
let w = { inner: { a: 1, b: "two" }, n: 3 }
println(w.inner.b)
println(w.inner)
let w2 = { ...w, inner: { ...w.inner, a: 5 } }
println(w2)
println(w == w2)
println(w == { inner: { a: 1, b: "two" }, n: 3 })
println(energy(q))
let mut total = 0.0
for p in ps { total = total + p.x }
println(total)
let ext = { ...q, extra: true }
println(ext)
let e = {}
println(e)
println(e == {})
let byname = #{ "a": { n: 1 }, "b": { n: 2 } }
println(byname.a.n)
println(byname.z.n)
let mut idx = #{}
for p in ps { idx = map_set(idx, p.name, p) }
println(map_len(idx))
println(idx.p2)
let mut acc = #{}
for i in 0..20 { acc = #{ ...acc, to_string(i % 7): i } }
println(acc)
acc = map_remove(acc, "3")
println(acc)
println(map_values(acc))
