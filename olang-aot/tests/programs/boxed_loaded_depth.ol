// The limit on call depth is one for compiled and loaded code together.
let m = match runtime.load_module(fs.join(fs.dirname(first(os.args())), "lib/plugin.ol"), #{}) { Ok(m) => m, Err(e) => e }
fn pong(n) = if n == 0 => 0 else => 1 + m.ping(pong, n - 1)
fn own(n) = if n == 0 => m.down(60000) else => 1 + own(n - 1)
println([attempt(() => pong(90000)), attempt(() => pong(150000))])
println([attempt(() => own(30000)), attempt(() => own(50000))])
println([attempt(() => m.down(90000)), attempt(() => m.down(150000)), m.small(1)])
