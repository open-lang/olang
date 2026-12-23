fn sum_to(xs, n) = {
    let mut s = 0
    for i in 0..n {
        println(i)
        s = s + xs[i]
    }
    s
}
println(sum_to([10, 20, 30], 3))
println(sum_to([10, 20, 30], 5))
