fn down(n) = if n == 0 => 0 else => 1 + down(n - 1)
share let deepest = down(99999)
