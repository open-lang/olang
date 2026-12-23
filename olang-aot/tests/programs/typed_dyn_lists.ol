// Arithmetic where a value of several kinds may be a list: lists add,
// and other pairs raise olang's error for the kinds they turn out to be.
fn grow(n) = if n == 0 => [1, 2] else => n
let mut acc = grow(0)
acc = acc + [3]
println(acc)
println(grow(0) + grow(0))
println(grow(5) + 1)
fn words(b) = if b => ["a"] else => "b"
println(words(true) + ["c"])
println(words(false) + "c")
