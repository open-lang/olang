fn check(n) = if n > 0 => Ok(n) else => Err(n)
fn run(n) = {
    let v = unwrap(check(n))
    v * 2
}
println(run(3))
println(run(-7))
