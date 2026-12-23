fn point(x, y) = { x: x, y: y, label: "p" + to_string(x) }
let p = point(1, 2)
println(p)
println([p.x, p.label, typeof(p), map_keys(p)])
let m = #{ "a": 1, "b": [2, 3], "a": 4 }
println([m, typeof(m), map_get(m, "a"), #{}])
let (a, b) = (10, "x")
let [c, d] = [3, 4]
let Ok(e) = Ok(5)
println([a, b, c, d, e])
for (k, v) in [("one", 1), ("two", 2)] { println(k + "=" + to_string(v)) }
let f = 2.5
println([-f, -(3), -(-f)])
println(p == { x: 1, y: 2, label: "p1" })
println(attempt(() => { let (q, r) = [1, 2, 3]; q }))
