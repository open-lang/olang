// A function whose C frame is not small, called to just under olang's
// limit of 100,000 calls: it answers, on whatever stack the process has.
fn down(n) = {
    let m = n - 1
    if n == 0 => sum(map([1, 2], (j) => j + n)) else => 1 + down(m)
}
println(down(90000))
println(down(99996))
