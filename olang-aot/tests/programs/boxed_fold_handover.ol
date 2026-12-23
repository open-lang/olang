// a fold's accumulator read and then handed on is written in place, and a
// shared one is copied, never changed under its other holders
let boxed_marker = 0..3
let words = map(0..5000, (i) => "w" + to_string(i % 3000))

let base = #{ "w0": 100 }
let counts = fold(words, base, (acc, w) => map_set(acc, w, (map_get(acc, w) ?? 0) + 1))
println(len(map_keys(counts)))
println(counts.w0)
println(base)

let seen = fold(words, #{}, (acc, w) => if map_get(acc, w) == () => map_set(acc, w, map_len(acc)) else => acc)
println(len(map_keys(seen)))
println(seen.w2999)

let start = [7]
let doubled = fold(0..5000, start, (acc, x) => acc + [x * 2])
println(len(doubled))
println(last(doubled))
println(start)

fn add_word(acc, w) = map_set(acc, w, (map_get(acc, w) ?? 0) + 1)
let by_fn = fold(words, #{}, add_word)
println(len(map_keys(by_fn)))
let one = #{ "a": 1 }
let two = add_word(one, "a")
println(one)
println(two)

let totals = fold(0..100, #{ "n": 0 }, (acc, x) => map_set(acc, "n", acc.n + x))
println(totals)
