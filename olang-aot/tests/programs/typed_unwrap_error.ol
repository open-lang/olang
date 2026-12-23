fn half(n) = if n % 2 == 0 => Ok(n / 2) else => Err("odd: " + to_string(n) + "\n")
println(unwrap(half(4)))
println(unwrap(half(5)))
