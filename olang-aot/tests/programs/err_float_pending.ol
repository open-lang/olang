fn f(a: Float, xs: List) -> Float = {
    let x = a * a
    let y = x + 1.0
    println("not printed")
    y + xs[9]
}
println("start")
println(f(1e200, [1.0]))
