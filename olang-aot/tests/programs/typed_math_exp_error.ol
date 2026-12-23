// An overflowing math.exp raises, as `*` does.
let mut x = 1.0
for i in range(0, 20) {
    x = x * 2.0
    println(math.exp(x))
}
