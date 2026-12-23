// skip, concat, head, tail, col.unique, map_merge and str.last_index_of in typed code.
fn total(xs) = if len(xs) == 0 => 0 else => head(xs) + total(tail(xs))

let xs = [1, 2, 3, 4, 5]
println(skip(xs, 2))
println(skip(xs, 9))
println(drop(xs, 0))
println(col.take(xs, 2))
println(col.drop(xs, 4))
println(concat(xs, [6, 7]))
println(concat([], ["a"]))
println(concat(["x"], ["y", "z"]))
println(concat([1], [2.5]))
println(head(xs))
println(head(["only"]))
println(tail(xs))
println(tail(["only"]))
println(total(xs))
let words = ["b", "a", "b", "c", "a", ""]
println(col.unique(words))
println(col.unique([3, 1, 3, -2, 1, 0, 0]))
println(col.unique([true, true, false, true]))
println(col.unique([]))

let a = #{ "x": 1, "y": 2 }
let b = #{ "y": 20, "z": 30 }
println(map_merge(a, b))
println(map_merge(b, a))
println(map_merge(#{}, a))
println(map_merge(a, #{}))
println(a)
let mut acc = #{}
for w in words {
    acc = map_merge(acc, #{ "k": w })
}
println(acc)

let s = "one, two, one, three"
println(str.last_index_of(s, "one"))
println(str.last_index_of(s, "four"))
println(str.last_index_of(s, ""))
println(str.last_index_of("héllo héllo", "llo"))
println(str.last_index_of("", ""))
println(str.last_index_of("aaa", "aa"))
