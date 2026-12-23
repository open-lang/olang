// `runtime.last_error()` after an `attempt` names the functions the error
// left and the line each was at, whichever side of the program they are on.
let m = match runtime.load_module(fs.join(fs.dirname(first(os.args())), "lib/plugin.ol"), #{}) { Ok(m) => m, Err(e) => e }
// (olang run names a lambda in some of its tiers and not in others)
fn shown(frames) = frames |> map((f) => [fs.basename(f.path), f.line, f.function ?? "<lambda>"])
fn broken(xs) = {
    let i = len(xs) + 2
    xs[i]
}
fn deep(n) = if n == 0 => broken([1]) else => 1 + deep(n - 1)
fn forever(n) = 1 + forever(n + 1)
fn typed(a: Int, b: Int) -> Int = {
    let xs = [a]
    xs[b]
}
println(attempt(() => deep(2)))
println(shown(runtime.last_error().frames))
attempt(() => map([1], (x) => broken([x])))
println(shown(runtime.last_error().frames))
attempt(() => {
    attempt(() => deep(0))
    typed(1, 7)
})
println(shown(runtime.last_error().frames))
// refused before it was entered
attempt(() => typed("one", 7))
println(shown(runtime.last_error().frames))
// no more than are kept
attempt(() => forever(0))
println(shown(runtime.last_error().frames))
println(attempt(() => m.deep_broken(2)))
println(shown(runtime.last_error().frames))
println(attempt(() => m.calls_back((x) => broken([x]))))
println(shown(runtime.last_error().frames))
println(shown(runtime.call_budget(() => deep(1), [], 60000).frames))
// typed code: each frame at its own call
use lib.last_error_typed { through, shorter }
println(attempt(() => through([1, 2], 3)))
println(shown(runtime.last_error().frames))
println(attempt(() => shorter([1, 2], 3)))
println(shown(runtime.last_error().frames))
// one expression with blocks in it: the last line a block ran
fn blocky(k) = (if k >= 0 => {
    let v = 1
    v
} else => 2) + [1][k + 5]
fn untaken(k) = (match k {
    1 => 2
    _ => {
        let v = 1
        v
    }
}) + [1][k]
println(attempt(() => blocky(1)))
println(shown(runtime.last_error().frames))
println(attempt(() => untaken(1)))
println(shown(runtime.last_error().frames))
