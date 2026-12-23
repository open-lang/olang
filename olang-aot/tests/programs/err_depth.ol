fn down(n) = if n == 0 => 0 else => 1 + down(n - 1)
println(down(1000))
println(down(200000))
