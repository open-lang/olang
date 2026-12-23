// a fresh map handed to map_set is written in place; a shared one is copied
let cache = cell(#{})
fn remember(i) = cell.set(cache, map_set(cell.take(cache), "k" + to_string(i), [i, "v" + to_string(i)]))
for i in 0..20000 { remember(i) }
let m = cell.take(cache)
println(len(map_keys(m)))
println(m.k19999)

fn same(x) = x
let kept = #{ "a": 1 }
let grown = map_set(same(kept), "b", 2)
println(kept)
println(grown)
let fewer = map_remove(map_set(same(kept), "c", 3), "a")
println(kept)
println(fewer)
let merged = map_merge(same(grown), #{ "z": 26 })
println(grown)
println(merged)
