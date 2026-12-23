// A parameter read once in a `while` condition is read on every
// iteration: it must not be handed to the call.
let t = cancel.token()
fn count_until_stopped(t) = {
    let mut n = 0
    while !cancel.is_set(t) && n < 1000 { n = n + 1 }
    n
}
println(count_until_stopped(t))
cancel.set(t)
println(count_until_stopped(t))
let r = runtime.call_cancellable((x) => x * 2, [21], cancel.token())
println(`${r.ok} ${r.value} ${r.cancelled}`)
let stopped = runtime.call_cancellable((x) => x * 2, [21], t)
println(`${stopped.ok} ${stopped.error}`)
fn firsts(xs) = {
    let mut k = 0
    while len(xs) > k + 2 { k = k + 1 }
    k
}
println(firsts("hello"))
