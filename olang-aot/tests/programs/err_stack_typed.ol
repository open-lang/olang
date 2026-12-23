// An uncaught error in typed code lists the call stack `olang run` lists.
fn inner(x) = {
    let y = x * 2
    y / (x - 4)
}

fn middle(x) = inner(x + 1)

fn outer(x) = {
    let a = middle(x)
    a + 1
}

println(outer(1))
println(outer(3))
