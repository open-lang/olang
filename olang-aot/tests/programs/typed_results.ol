// unwrap, is_ok and is_err of Results
fn half(n) = if n % 2 == 0 => Ok(n / 2) else => Err("odd: " + to_string(n))
fn names(ok) = if ok => Ok(["a", "b"]) else => Err(0)

println(unwrap(half(10)))
println(is_ok(half(3)), is_err(half(3)), is_ok(half(4)), is_err(half(4)))
let xs = unwrap(names(true))
println(xs)
println(len(unwrap(names(true))) + unwrap(half(8)))
let mut total = 0
for n in [2, 4, 6] {
    if is_ok(half(n)) => {
        total = total + unwrap(half(n))
    }
}
println(total)
