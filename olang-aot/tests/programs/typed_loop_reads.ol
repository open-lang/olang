// A parameter read on every iteration of a while condition and body.
fn count_short(xs: [Int]) = {
    let mut n = 0
    while len(xs) > n && n < 1000 {
        n = n + 1
    }
    n
}
fn total(xs: [Int]) = {
    let mut i = 0
    let mut s = 0
    while i < len(xs) {
        s = s + max(xs[i], 0)
        i = i + 1
    }
    s
}
println(count_short([1, 2, 3]))
println(count_short([]))
println(total([4, -1, 5]))
