let boxed_marker = 0..3
let parts = map([1, 2], (chunk) => {
    let mut gaps = []
    for i in 0..chunk { gaps = gaps + [i] }
    gaps
})
println(parts)
let mut gaps = [9]
println(gaps)
println(par_map([1, 2], (chunk) => {
    let mut later = 0
    while later < chunk { later = later + 1 }
    later
}))
fn count(n) = {
    let mut later = n
    later = later + 1
    later
}
println(count(4))
fn inner(n) = {
    if n > 0 => { let mut later = n
        later = later * 2
        println(later) }
    n
}
println(inner(3))
let later = 100
println([later, count(1), inner(1)])
let seen = 100
fn around(n) = {
    let before = seen
    if n > 0 => { let mut seen = n
        seen = seen + 1
        println(seen) }
    [before, seen]
}
println(around(1))
println(around(0))
use lib.local_names { firsts, again }
firsts |> map((r) => println(r))
again() |> map((r) => println(r))
