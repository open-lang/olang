// Calling what is no function names it, as the caller wrote it.
let boxed_marker = 0..3
let count = 5
fn by_parameter(a) = a(1)
fn by_global() = count(1)
fn by_local() = { let table = #{ "k": 1 }
  table("k") }
println(map([1, 1.5, "s", true, [1], (1, 2), Ok(1)], (v) => attempt(() => by_parameter(v))))
println(attempt(by_global))
println(attempt(by_local))
println(attempt(() => count(by: 2)))
println(attempt(() => 5 |> count))
println(attempt(() => [count][0](1)))
println(attempt(() => map([1], count)))
