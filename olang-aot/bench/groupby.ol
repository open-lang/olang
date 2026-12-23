let n = 2000000
fn summarize(n) = {
    let mut by_region = #{}
    let mut seed = 42
    let mut i = 0
    while i < n {
        seed = seed * 48271 % 2147483647
        let region = "r" + to_string(seed % 300)
        seed = seed * 48271 % 2147483647
        let amount = seed % 10000
        let cur = by_region[region] ?? { count: 0, total: 0, top: 0 }
        by_region = map_set(by_region, region, { count: cur.count + 1, total: cur.total + amount, top: max(cur.top, amount) })
        i = i + 1
    }
    by_region
}
let t0 = time.monotonic_ms()
let by_region = summarize(n)
let mut check = 0
for (region, s) in entries(by_region) {
    check = (check * 31 + s.count * 7 + s.total + s.top) % 1000000007
}
println(`CHECK ${map_len(by_region) * 1000000000000 + check}`)
println(`MS ${time.monotonic_ms() - t0}`)
