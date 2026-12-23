// Two lambdas written inline, one in the other, and a function the inner
// one calls: each has its frame, and a lambda that is one expression
// leaves its error at the statement around it.
fn ratio(a, b) = a / b
fn table(n) = {
    let first = 3
    map(0..n, (i) => {
        let top = i + first
        map(0..n, (j) => ratio(top, 2 - j))
    })
}
println(table(2))
println(table(3))
