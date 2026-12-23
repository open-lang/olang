fn go(xs) = {
    println(xs)
    go(tail(xs))
}
go(["a", "b"])
