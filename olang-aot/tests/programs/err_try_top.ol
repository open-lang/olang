fn check(n) = if n > 0 => Ok(n) else => Err("not positive")
let a = check(3)?
println(a)
let b = check(0)?
println(b)
