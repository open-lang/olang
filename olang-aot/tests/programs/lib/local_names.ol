// Functions that write `later`, bound at the end of the file, and have
// something of their own by that name. `firsts` calls them before it is
// bound, `again` after.
fn block(n) = {
    if n > 0 => { let mut later = 1
        later = later + 1
        println(later) }
    later = later + n
    later
}
fn loop_variable(n) = {
    let mut sum = 0
    for later in [1, 2] { sum = sum + later }
    println(sum)
    later = later + n
    [sum, later]
}
fn match_binding(n) = {
    let twice = match n { later => later * 2 }
    println(twice)
    later = twice
    twice
}
fn read_then_match(n) = {
    let first = later
    let twice = match n { later => later * 2 }
    later = twice
    [first, twice]
}
fn lambda_parameter(n) = {
    let next = map([n], (later) => later + 1)
    println(next)
    later = later + n
    [next, later]
}
fn nested_function(n) = {
    fn half(later) = later / 2
    println(half(n))
    later = n + later
    later
}
fn before_let(n) = {
    let first = later
    let mut later = n
    later = later + 1
    [first, later]
}
fn branch(n) = {
    if n > 100 => { later = later + 1 }
    let mut other = n
    other
}
fn only_written(n) = {
    later = n
    later = later + 1
    later
}
fn captured(n) = {
    let read = () => later
    if n > 100 => { later = n }
    read()
}
fn in_place(n) = {
    for i in 0..n { later = later + i }
    later
}
fn calls(n) = [
    attempt(() => block(n)),
    attempt(() => loop_variable(n)),
    attempt(() => match_binding(n)),
    attempt(() => read_then_match(n)),
    attempt(() => lambda_parameter(n)),
    attempt(() => nested_function(n)),
    attempt(() => before_let(n)),
    attempt(() => branch(n)),
    attempt(() => only_written(n)),
    attempt(() => captured(n)),
    attempt(() => in_place(n)),
    attempt(() => in_place(0))
]
share let firsts = calls(2)
let mut later = 100
share fn again() = calls(2)
