// a fold step that reads its map accumulator and then sets it writes it in
// place; a shared map passed in is copied, never changed under its holders
let words = map(0..5000, (i) => "w" + to_string(i % 3000))
let base = #{ "w0": 100 }
let counts = fold(words, base, (acc, w) => map_set(acc, w, (map_get(acc, w) ?? 0) + 1))
println(len(map_keys(counts)))
println(map_get(counts, "w0") ?? 0)
println(len(map_keys(base)))
fn add_word(acc, w) = map_set(acc, w, (map_get(acc, w) ?? 0) + 1)
let one = #{ "a": 1 }
let two = add_word(one, "a")
println(map_get(one, "a") ?? 0)
println(map_get(two, "a") ?? 0)
let by_fn = fold(words, one, add_word)
println(map_get(one, "a") ?? 0)
println(len(map_keys(by_fn)))
let seen = fold(words, #{}, (acc, w) => if map_get(acc, w) == () => map_set(acc, w, map_len(acc)) else => acc)
println(len(map_keys(seen)))
println(map_get(seen, "w2999") ?? 0)
let same = fold(words, #{ "k": 1 }, (acc, w) => map_set(acc, "k", map_get(acc, "k") ?? 0))
println(map_get(same, "k") ?? 0)
