// Constructs the boxed back end used to refuse: `break` with a value,
// `let` without a value, a module used as a value.
use lib.shapes

let mut i = 0
let found = loop {
    i = i + 1
    if i % 7 == 0 => break i * 10
}
println(found)

let mut n = 0
let w = while n < 100 {
    n = n + 1
    if n * n > 50 => break n
}
println(w)
println(while n < 3 { n = n + 1 })

let f = for x in [3, 8, 12, 20] {
    if x > 10 => break `first big: ${x}`
}
println(f)
let none = for x in [1, 2] { if x > 5 => break x }
println(none)

let nested = loop {
    let inner = loop { break 5 }
    break inner + 1
}
println(nested)

fn search(xs, want) = {
    let mut k = 0
    loop {
        if k >= len(xs) => break -1
        if xs[k] == want => break k
        k = k + 1
    }
}
println(search([4, 5, 6], 6))
println(search([4, 5, 6], 9))

let pending
println(typeof(pending))
let mut later
later = "set"
println(later)
fn local_unit() = {
    let x
    x == ()
}
println(local_unit())

fn use_shapes(m, r) = m.square_area(r)
println(use_shapes(shapes, 2))
let m = shapes
println(m.UNIT_SIDE)
println(typeof(shapes))
