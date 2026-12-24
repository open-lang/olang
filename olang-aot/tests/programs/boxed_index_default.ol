// `xs[i] ?? d` on values of any kind.
fn at(xs, i) = xs[i] ?? "none"
let mixed = [1, "two", (), [3]]
for i in [-1, 0, 1, 2, 3, 4] { println(at(mixed, i)) }
println(at(#{ "a": 1 }, "a"))
println(at(#{ "a": 1 }, "b"))
println(at((1, 2), 1))
println(attempt(() => at((1, 2), 5)))
println(attempt(() => at("ab", 5)))
println(attempt(() => at([1], "a")))
println(attempt(() => at(5, 0)))
