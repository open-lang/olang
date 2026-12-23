// A fold whose step hands its accumulator on (map_set, a function of
// the program's own) owns it: built in place, the same answers.
fn add_name(names, entry) = map_set(names, entry[0], entry[1])

let entries = map(range(0, 2000), (i) => ["k" + to_string(i % 1500), i])
let by_key = fold(entries, #{}, (seen, entry) => map_set(seen, entry[0], entry[1]))
println(len(map_keys(by_key)))
println(map_get(by_key, "k7"))
let doubled = fold(entries, #{}, (acc, entry) => {
    let (key, n) = (entry[0], entry[1])
    map_set(acc, key, n * 2)
})
println(map_get(doubled, "k1499"))
let start = #{ "kept": 1 }
let grown = fold(entries, start, (acc, entry) => add_name(acc, entry))
println(len(map_keys(grown)))
println(len(map_keys(start)))
let merged = fold(range(0, 5), #{}, (acc, i) => map_merge(acc, #{ "n" + to_string(i): i * i }))
println(merged)
