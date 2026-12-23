fn once(xs) = fold(filter(map(xs, (x) => x * 3), (x) => x % 2 == 0), 0, (acc, x) => acc + x)
fn run(rounds) = {
    let xs = range(0, 500)
    let mut total = 0
    let mut i = 0
    while i < rounds {
        total = total + once(xs)
        i = i + 1
    }
    total
}
println(run(400))
