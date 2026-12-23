// An error raised in loaded code, through a compiled function it called.
let m = match runtime.load_module(fs.join(fs.dirname(first(os.args())), "lib/plugin.ol"), #{}) { Ok(m) => m, Err(e) => e }
println(attempt(() => m.broken([1])))
fn middle(x) = {
    let y = m.deep_broken(x)
    y + 1
}
fn outer(x) = {
    let z = m.calls_back(middle)
    z + x
}
println([outer(1), 1])
