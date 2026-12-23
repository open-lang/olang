let mut x = 1e300
let mut k = 0
while k < 5 {
    x = x * 1e10 + 1.0
    k = k + 1
}
println(x)
