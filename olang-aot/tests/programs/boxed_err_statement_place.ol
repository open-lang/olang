// In boxed code: a `while` condition evaluated again after its body is
// placed at the `while`, on a line that holds the body's statement too.
fn halvings(start) = {
    let seen = [start, "start"]
    let mut left = start
    while 8 / left > 0 { left = left - 1 }
    seen
}
println([1, "a"])
println(halvings(2))
