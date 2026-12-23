// A Float loop inside a map's lambda overflows: the error is at the loop's
// statement, under the lambda and the function that holds it.
fn grow(rounds: Int) = map(0..3, (k) => {
    let mut total = 1.0e300
    let mut other = 0.5
    for i in 0..rounds { other = other + 0.25  total = total * (1.0 + to_float(k)) }
    total + other
})
println(grow(10))
println(grow(2000))
