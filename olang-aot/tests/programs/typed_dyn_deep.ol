// Containers whose items become of several kinds after they were made of
// one: the earlier ones are taken as they are.
let mut xs = [1, 2]
xs = [1, "a"]
println(xs)
let mut ys = [1, 2]
ys = ys + [3]
println(ys)
let rows = [[1], [2, "b"]]
println(rows)
for r in rows { println(len(r)) }
let mut m = #{"a": 1}
m = #{"a": 1, "b": "two"}
println(m)
fn wrap(b) = if b => [1] else => ["x", 2.5]
println(wrap(true) == [1])
println(wrap(false))
let mut zs = [1, 2]
zs = zs + ["three"]
println(zs)
let table = #{"n": 1, "s": "x", "l": [1, 2]}
for k in ["n", "s", "l"] { println(table[k]) }
let grid = [[1, 2], ["a"], []]
println(grid[1][0])
println(len(grid[2]))
fn nest(b) = if b => [[1]] else => [["z"]]
println(nest(true) == nest(true))
println(nest(true) == nest(false))
fn mixed(b) = if b => [1, 2] else => [1.0, "x"]
println(mixed(true) == [1, 2])
println(mixed(false) == [1, 2])
println(mixed(false) == [1.0, "x"])
println([[]] == [["a"]])
println(nest(false) == [["z"]])
let mm = #{ "a": [1] }
println(mm.a ?? ["x"])
println(mm.b ?? ["x"])
