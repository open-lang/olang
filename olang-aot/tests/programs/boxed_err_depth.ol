// A boxed program has the same 100,000 calls `olang run` allows: its top
// level, and that of a file it imports, count as none of them.
use lib.depth { deepest }
fn down(n) = if n == 0 => 0 else => 1 + down(n - 1)
println([deepest, "in lib/depth.ol"])
println(down(99999))
println(is_err(attempt(() => down(99999))))
println(down(100000))
