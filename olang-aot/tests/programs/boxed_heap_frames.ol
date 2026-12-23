// The heap profile names compiled functions: a site's function and line
// are the ones the run names (its frames are on the profiler's stack).
runtime.heap_start(#{ "rate": 65536 })
let cache = cell(#{})
fn remember(i) = cell.set(cache, map_set(cell.take(cache), "k" + to_string(i), [i, "v" + to_string(i)]))
let before = runtime.heap()
for i in 0..20000 { remember(i) }
let d = runtime.heap_diff(before, runtime.heap())
let top = first(d.sites)
println([top.function, top.line, top.scope])
