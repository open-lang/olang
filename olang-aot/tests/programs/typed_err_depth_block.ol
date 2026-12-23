// A call that would go too deep fails at the statement that makes it,
// inside the function's own block, not at its declaration.
fn down(n) = {
    let m = n - 1
    if n == 0 => 0 else => 1 + down(m)
}
println(down(10))
println(down(200000))
