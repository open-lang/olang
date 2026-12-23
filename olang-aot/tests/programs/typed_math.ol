// The math module in typed code: its functions, constants and Int operations.
fn show(x) = println(x)

let xs = [0.0, 0.5, -0.75, 1.0, 2.5, 10.0, -3.25]
for x in xs {
    println(`${math.cbrt(x)} ${math.fract(x)} ${math.tan(x)} ${math.atan(x)}`)
    println(`${math.sinh(x)} ${math.cosh(x)} ${math.tanh(x)} ${math.exp(x)} ${math.exp2(x)}`)
    println(`${math.degrees(x)} ${math.radians(x)} ${math.sign(x)} ${math.atan2(x, 1.5)}`)
    println(`${math.pow(x, 2)} ${math.pow(2, x)} ${math.pow(abs(x), 0.5 + x * 0.0)}`)
}
for x in [0.25, 1.0, 3.0, 100.0, 1e-300] {
    println(`${math.ln(x)} ${math.log2(x)} ${math.log10(x)} ${math.log(x, 3)} ${math.log(x, 0.5)}`)
}
for x in [-1.0, -0.5, 0.0, 0.5, 1.0] {
    println(`${math.asin(x)} ${math.acos(x)}`)
}
for n in [0, 1, -1, 7, -12, 100] {
    println(`${math.cbrt(n)} ${math.exp(n)} ${math.sign(n)} ${math.degrees(n)} ${math.atan2(1, n)}`)
}
println(math.PI)
println(math.E + math.TAU)
println([math.SQRT_2, math.SQRT_3, math.LN_2, math.LN_10, math.LOG2_E, math.LOG10_E])

// Two Ints: an Int.
println(math.pow(2, 10))
println(math.pow(-3, 3))
println(math.pow(0, 0))
println(math.pow(7, 0))
println(math.pow(-1, 5000000000))
println(math.pow(1, 9000000000))
println(math.pow(0, 9000000000))
println(math.pow(2, 62))
println(math.pow(-2, 63))

println(math.gcd(12, 18))
println(math.gcd(-12, 18))
println(math.gcd(0, 0))
println(math.gcd(0, -5))
println(math.lcm(4, 6))
println(math.lcm(-4, 6))
println(math.lcm(0, 6))
println(math.factorial(0))
println(math.factorial(20))

let mut acc = 0
for i in range(0, 64) {
    acc = math.wrapping_add(acc, math.wrapping_mul(i, 6364136223846793005))
    acc = math.rotl(acc, i) + 0 * math.rotr(acc, 63 - i)
}
println(acc)
println(math.wrapping_sub(-9223372036854775807, 5))
println(math.wrapping_shl(1, 63))
println(math.ushr(-1, 60))
println(math.popcount(-1))
println(math.clz(0))
println(math.clz(1))
println(math.ctz(0))
println(math.ctz(48))
show(math.rotr(1, 1))
