fn sum_to(n) = {
    let mut total = 0
    let mut i = 0
    while i <= n {
        total = total + i % 7
        i = i + 1
    }
    total
}
println(sum_to(3000000))
