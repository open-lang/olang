// A function shows its name wherever it is read from; a lambda has none
// unless it calls itself by one.
let boxed_marker = 0..3
use lib.early_reads { after }
fn plain(x) = x
fn outer() = { fn nested(x) = x
  nested }
fn counting() = { let down = (n) => if n == 0 => 0 else => down(n - 1)
  [down, down(3)] }
println(plain)
println([plain, after, outer()])
println(#{ "f": plain })
println({ f: plain })
println(`it is ${plain}`)
println(to_string(Ok(plain)))
println((x) => x)
let lambda = (x) => x
println(lambda)
println(counting())
println(map([plain, lambda], (f) => f(1)))
