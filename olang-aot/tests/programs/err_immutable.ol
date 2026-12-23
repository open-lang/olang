// A write to a binding not declared `mut` is refused before anything runs.
println("never printed")
fn f(n) = n + 1
let fixed = f(1)
fixed = 2
println(fixed)
