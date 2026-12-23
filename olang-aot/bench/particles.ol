let n = 4000
let steps = 4000
let dt = 0.01
fn gen(n) = {
    let mut ps = []
    let mut seed = 42
    for i in 0..n {
        seed = seed * 48271 % 2147483647
        let x = 100.0 * to_float(seed) / 2147483647.0
        seed = seed * 48271 % 2147483647
        let y = 100.0 * to_float(seed) / 2147483647.0
        seed = seed * 48271 % 2147483647
        let vx = 20.0 * to_float(seed) / 2147483647.0 - 10.0
        seed = seed * 48271 % 2147483647
        let vy = 20.0 * to_float(seed) / 2147483647.0 - 10.0
        ps = ps + [{ x: x, y: y, vx: vx, vy: vy, hits: 0 }]
    }
    ps
}
fn step(p, dt) = {
    let dx = p.vx * dt
    let dy = p.vy * dt
    let x = p.x + dx
    let y = p.y + dy
    let mut q = { ...p, x: x, y: y }
    if x < 0.0 || x > 100.0 => { q = { ...q, vx: 0.0 - p.vx, hits: q.hits + 1 } }
    if y < 0.0 || y > 100.0 => { q = { ...q, vy: 0.0 - p.vy, hits: q.hits + 1 } }
    q
}
fn simulate(ps0, steps, dt) = {
    let mut ps = ps0
    let mut s = 0
    while s < steps {
        for i in 0..len(ps) {
            ps[i] = step(ps[i], dt)
        }
        s = s + 1
    }
    ps
}
let ps = gen(n)
let t0 = time.monotonic_ms()
let out = simulate(ps, steps, dt)
let mut hits = 0
let mut sum = 0.0
for p in out {
    hits = hits + p.hits
    sum = sum + p.x + p.y
}
println(`CHECK ${hits * 1000000 + to_int(math.round(sum))}`)
println(`MS ${time.monotonic_ms() - t0}`)
