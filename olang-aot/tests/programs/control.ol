fn fib(n) = if n < 2 => n else => fib(n - 1) + fib(n - 2)
println(fib(20))
fn is_even(n) = if n == 0 => true else => is_odd(n - 1)
fn is_odd(n) = if n == 0 => false else => is_even(n - 1)
println(is_even(10))
fn first_over(xs, limit) = {
    for x in xs {
        if x > limit => { return x }
    }
    -1
}
println(first_over([1, 5, 9, 12], 6))
println(first_over([1, 2], 6))
let mut i = 0
let mut odd = 0
loop {
    i = i + 1
    if i > 10 => { break }
    if i % 2 == 0 => { continue }
    odd = odd + i
}
println(odd)
let mut k = 0
while k < 100 { k = k + 7 }
println(k)
let label = if k > 50 => "big" else => "small"
println(label)
fn scale(x, by = 10) = x * by
println(scale(4))
println(scale(4, 3))
fn double(x) = x * 2
println(5 |> double)
let mut steps = 0
for j in 1..=4 { steps = steps + j }
println(steps)
fn typed(n: Int, f: Float) -> Float = to_float(n) * f
println(typed(3, 1.5))
