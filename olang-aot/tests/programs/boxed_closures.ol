fn adder(k) = (x) => x + k
fn scaler(k, by = 2) = (x, extra = 0) => x * k * by + extra
let adders = map([1, 10, 100], adder)
println(map(adders, (f) => f(5)))
println(col.sort_by([3, 1, 2], adder(0)))
println(any(adders, (f) => f(0) == 10))
let s = [scaler(1), scaler(3, 1)]
println(map(s, (f) => f(2)))
println(map(s, (f) => f(2, 1)))
println(fold(adders, 0, (acc, f) => f(acc)))
println(filter([1, 2, 3, 4], (x) => x % 2 == 0))
println(attempt(() => map([1, 2], (x) => if x == 2 => raise("no two") else => x)))
fn nested(n) = {
    fn fact(k) = if k <= 1 => 1 else => k * fact(k - 1)
    fn even(k) = if k == 0 => true else => odd(k - 1)
    fn odd(k) = if k == 0 => false else => even(k - 1)
    let fib = (k) => if k < 2 => k else => fib(k - 1) + fib(k - 2)
    [fact(n), even(n), odd(n), fib(n), map([3, 4], fact)]
}
println(nested(7))
let squares = chan.new()
par for x in [1, 2, 3, 4] {
    if x == 2 => continue
    chan.send(squares, x * x + 10)
}
println(sort(map(0..3, (i) => unwrap(chan.recv(squares)))))
println(attempt(() => { par for x in [1, 2] { if x == 2 => break } }))
