// A self-call in tail position takes no call depth, as on every olang
// tier: these go far past the 100000-frame limit.
// (boxed: the typed back end refuses a binding of two kinds)
let either = if len(os.args()) > 5 => "many" else => 0
println(either)
fn sum_down(n, acc) = if n <= 0 => acc else => sum_down(n - 1, acc + n)
println(sum_down(300000, 0))

fn collatz_steps(n, steps) =
    if n == 1 => steps
    else => if n % 2 == 0 => collatz_steps(n / 2, steps + 1)
    else => collatz_steps(3 * n + 1, steps + 1)
println(collatz_steps(77031, 0))

fn count(xs, i, acc) = {
    if i >= len(xs) => {
        return acc
    }
    let here = xs[i]
    count(xs, i + 1, acc + [here * 2])
}
println(count([1, 2, 3], 0, []))

fn walk(n, label) = match n {
    0 => label,
    _ => walk(n - 1, `${label}.`)
}
println(len(walk(200000, "")))

fn ends(s, k) = {
    let t = s + "x"
    if k == 0 => t else => ends(t, k - 1)
}
println(ends("", 5))

// not a tail call: the depth limit still holds
fn probe(n) = if n <= 0 => 0 else => 1 + probe(n - 1)
println(probe(90000))
