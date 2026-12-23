let rate = 0.25
let count = 4
fn cost(units) = to_float(units) * rate * to_float(count)
println(cost(10))
let mut tally = 0
for i in 0..count { tally = tally + i }
println(tally)
