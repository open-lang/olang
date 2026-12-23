// An error is placed at the innermost statement running, by line and
// column: the `if` here, though its line has a statement after it.
fn steps(limit, size) = {
    let mut count = 0
    for i in 0..4 {
        if 1.0 < limit / size => { break }
        count = count + 1
    }
    count
}
println(steps(1.0, 2.0))
println(steps(1.0, 0.0))
