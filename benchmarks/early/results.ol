fn half(n) = if n % 2 == 0 => Ok(n / 2) else => Err(n)
fn run(n) = {
    let mut total = 0
    let mut i = 0
    while i < n {
        let r = half(i)
        total = total + match r {
            Ok(v) => 1,
            Err(e) => 2
        }
        i = i + 1
    }
    total
}
println(run(300000))
