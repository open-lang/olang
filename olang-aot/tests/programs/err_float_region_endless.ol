// Without its overflow this loop never ends.
fn spin(x) = {
    let mut s = x
    let mut k = 0
    while k >= 0 {
        s = s * 1.5 + 1.0
        k = (k + 1) % 100
    }
    s
}
println("start")
println(spin(1.0))
