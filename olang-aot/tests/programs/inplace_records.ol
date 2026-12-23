// Records handed over to a function that updates them (`ps[i] = f(ps[i])`)
// and map reads followed by a write of the same key.
fn bump(p, d) = {
    let before = p.n
    let mut q = { ...p, n: p.n + d }
    if q.n > 10 => { q = { ...q, big: true } }
    // reads after the update still see the argument's own fields
    { ...q, was: before + p.n - p.n }
}
fn move_once(p) = {
    let r = { ...p, x: p.x + 1.5 }
    if p.x > 2.0 => { ...r, x: 0.0 } else => r
}
fn run() = {
    let mut ps = []
    for i in 0..4 {
        ps = ps + [{ n: i * 3, big: false, was: 0, name: `p${i}` }]
    }
    // a copy of the list shares every record with it
    let keep = ps
    for round in 0..3 {
        for i in 0..len(ps) {
            ps[i] = bump(ps[i], round + i)
        }
    }
    println(keep)
    println(ps)
    // one record in two slots of one list
    let r = { x: 1.0, y: 2.0 }
    let mut qs = [r, r, r]
    for i in 0..len(qs) {
        qs = col.set(qs, i, move_once(qs[i]))
        qs[i] = move_once(qs[i])
    }
    println(r)
    println(qs)
    // the same key read, tested and set; a removal between
    let mut m = #{}
    let words = ["a", "b", "a", "c", "a", "b"]
    for w in words {
        let k = w + "!"
        let cur = if map_has_key(m, k) => map_get(m, k) else => 0
        m = map_set(m, k, cur + 1)
        m = map_set(m, k, (map_get(m, k) ?? 0) + 10)
        if w == "c" => { m = map_remove(m, "a!") }
        println(`${k} ${map_get(m, k)} ${map_has_key(m, "a!")} ${map_len(m)}`)
    }
    let snapshot = m
    let mut key = "b"
    key = key + "!"
    m = map_set(m, key, 0)
    key = key + "?"
    println(`${map_get(m, key)} ${map_get(m, "b!")} ${map_get(snapshot, "b!")}`)
    println(m)
}
run()
fn grow(p, k) = {
    let q = { ...p, v: p.v * k }
    q
}
fn doubling() = {
    let mut big = [{ v: 1 }, { v: 2 }]
    for s in 0..70 {
        for i in 0..len(big) {
            big[i] = grow(big[i], 2)
        }
        if s % 20 == 0 => { println(big) }
    }
    big
}
println(doubling())
