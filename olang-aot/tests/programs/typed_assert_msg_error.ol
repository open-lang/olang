fn checked(n) = {
    assert(n >= 0, "negative input")
    n + 1
}
println(checked(1))
println(checked(-1))
