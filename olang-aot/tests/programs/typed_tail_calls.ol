// A function calling itself in tail position starts again instead of
// nesting, as olang run does: deep tail recursion stays within the call
// depth.
fn sum_down(n, acc) = if n == 0 => acc else => sum_down(n - 1, acc + n)
println(sum_down(300000, 0))

fn count(n) = {
    if n == 0 => { return 0 }
    return count(n - 1)
}
println(count(250000))

// Heap arguments built in the frame outlive it.
fn build(n, acc) = if n == 0 => acc else => build(n - 1, acc + to_string(n % 10))
println(str.length(build(20000, "")))

fn last_of(xs, i) = match i {
    0 => xs[0],
    _ => last_of(xs + [i], i - 1),
}
println(last_of([7], 300))

fn mean_down(n, total, k) = {
    let half = total / 2.0
    if n == 0 => half + k else => mean_down(n - 1, total + 1.5, k + 1)
}
println(mean_down(120000, 0.0, 0))

// Not in tail position: still counts.
fn depth(n) = if n == 0 => 0 else => 1 + depth(n - 1)
println(depth(1000))
