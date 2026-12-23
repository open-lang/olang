// Code that arrives at run time runs in the interpreter's VM: values and
// functions cross both ways, on this thread and on others.
let m = match runtime.load_module(fs.join(fs.dirname(first(os.args())), "lib/plugin.ol"), #{}) { Ok(m) => m, Err(e) => e }
fn twice(n) = n * 2
fn make(k) = (x) => x * k
println(["calls", m.small(4), m.count(1000), m.opt(1), m.opt(1, b: 2), m.typed(1)])
// one bridge for every compiled closure: each call must run its own
for k in 0..4 { println(["each", k, m.each(make(k), [1, 2, 3]), m.total(make(k), [1, 2, 3])]) }
let add3 = m.adder(3)
let add4 = m.adder(4)
println(["closures", add3(1), add4(1), [1, 2] |> map(add3), [3, 1, 2] |> col.sort_by(m.typed), m.each(twice, [5])])
let b = m.make(2, 3)
println(["types", b.area(), m.area_of(b), b.w])
println(["errors", attempt(() => m.typed("x")), attempt(() => m.opt()), attempt(() => m.deep_broken(3))])
println(["caught", m.caught((x) => x * 4), m.caught((x) => [1][x + 8])])
println(["budget", runtime.call_budget(m.count, [1000], 60000).value])
println(["denied", attempt(() => m.reads("x")), attempt(() => par_map([1, 2], (n) => m.reads("x")))])
println(["par_map", par_map([1, 2, 3, 40], (n) => m.small(n)), par_map([1, 2, 3], m.small)])
let answers = chan.new()
par for i in 1..4 { chan.send(answers, m.area_of(m.make(i, i))) }
println(["par for", range(0, 3) |> map((i) => match chan.recv(answers) { Ok(v) => v, Err(e) => e }) |> sort])
let done = spawn { chan.send(answers, [m.small(5), b.area()]) }
println(["task", chan.recv(answers)])
println(["eval", meta.eval("fn g(x) = x * 10\n[1, 2] |> map(g)"), meta.eval("let xs = [1]\nxs[4]")])
println(["evaluated function", match meta.eval("(x) => x + 1") { Ok(f) => [f(1), [5] |> map(f)], Err(e) => e }])
