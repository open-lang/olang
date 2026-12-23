// An error of a compiled function that loaded code called back.
let m = match runtime.load_module(fs.join(fs.dirname(first(os.args())), "lib/plugin.ol"), #{}) { Ok(m) => m, Err(e) => e }
println(attempt(() => m.broken([1])))
fn angry(n) = {
    let xs = [1]
    xs[n + 5]
}
fn outer(n) = {
    let k = m.calls_back(angry)
    k + n
}
println([outer(2), 1])
