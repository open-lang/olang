// Lists holding only 0 and 1, kept as bytes, against olang run.
fn sieve(n) = {
    let mut composite = map(0..n, (i) => 0) + [0]
    let mut i = 2
    while i * i <= n {
        if composite[i] == 0 => {
            let mut j = i * i
            while j <= n {
                composite = col.set(composite, j, 1)
                j = j + i
            }
        }
        i = i + 1
    }
    composite
}
fn count_zero(flags, from) = {
    let mut count = 0
    for p in from..len(flags) { if flags[p] == 0 => { count = count + 1 } }
    count
}
fn ones(flags) = {
    let mut total = 0
    for f in flags { total = total + f }
    total
}
fn toggled(flags, at) = {
    let mut out = flags
    out[at] = 1
    out[at + 1] = 0
    out
}
fn grown() = {
    let mut xs = []
    for k in 0..40 {
        if k % 3 == 0 => { xs = xs + [1] } else => { xs = xs + [0, 0] }
    }
    let ys = xs + [1, 1]
    let zs = [0, 1] + ys
    len(zs) * 1000 + ones(zs)
}
let flags = sieve(1000)
println(count_zero(flags, 2))
let copy = flags
let changed = toggled(flags, 7)
println(`${ones(copy)} ${ones(changed)} ${copy[7]} ${changed[7]} ${changed[8]}`)
println(grown())
let mut bits = [1, 0, 1, 1]
bits[1] = 1
println(ones(bits) + len(bits) * 10)
println(bits[4])
