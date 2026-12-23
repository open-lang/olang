// The builtins boxed code answers from their arguments in place, and the
// kinds they leave to the engine: same answers, same errors, and nothing
// another name holds is changed.
type Point = struct { x: Int, y: Int }

fn report(label: Any, f: Any) = println(label + ": " + show(attempt(f)))

let record: Any = { a: 1, b: "two", c: [3] }
let spread = { ...record, b: 2, d: 4 }
println(spread)
println(record)
println(typeof(spread))
println({ ...record, ...{ c: 0, e: 5 }, a: 9 })
println({ first: 0, ...record })
let table: Any = #{ "k": 1, "1": "one", "true": "yes" }
println(#{ ...table, "k": 2, "z": 3 })
println(table)
println(typeof({ ...table, q: 1 }))
println(#{ ...record })
println({ ...#{} })

println([map_get(record, "a"), map_get(record, "none"), map_get((), "a"), map_get(table, 1), map_get(table, true)])
println([map_has_key(record, "b"), map_has_key(table, "none"), map_has_key(table, 1)])
println([len([1, 2]), len((1, 2, 3)), len("héllo"), len("")])
println([first([7, 8]), last([7, 8]), first([]), last((1, 2)), first("héy"), last("hé")])
println([to_string("open"), to_string(3), to_string([1, "a"])])

let point: Any = Point { x: 1, y: 2 }
println(map_get(point, "y"))
println(map_has_key(point, "z"))

report("get", () => map_get(5, "a"))
report("key", () => map_get(record, [1]))
report("has", () => map_has_key([1], "a"))
report("len", () => len(5))
report("first", () => first(5))
report("spread", () => { ...record, ...[1] })
report("base", () => { ...5 })

// a write to a list something else holds leaves the other as it was
fn snapshots(n: Any) = {
    let mut row: Any = [0, 0, 0]
    let mut seen: Any = []
    for i in 0..n {
        seen = seen + [row]
        row[i % 3] = i + 1
        row = col.set(row, 0, "s" + to_string(i))
    }
    [seen, row]
}
println(snapshots(4))
report("write", () => {
    let mut row: Any = [1, 2]
    let kept = row
    row[5] = 0
    kept
})
report("write negative", () => {
    let mut row: Any = [1, 2]
    let kept = row
    row[-1] = 0
    kept
})
let left: Any = [1, 2]
let joined = left + [3]
println([left, joined, left + [], [] + left])

// builtins and functions called through a value
let by_name: Any = #{ "len": len, "last": last, "own": (xs) => len(xs) + 1 }
println(map(["len", "last", "own"], (name) => { let f = map_get(by_name, name); f([4, 5, 6]) }))
report("arity", () => { let f: Any = len; f([1], 2) })

// one read, records whose fields lie in different places or are missing
let shapes: Any = [
    { a: 1, ab: 2, abc: 3 },
    { abc: 4, ab: 5, a: 6 },
    { ab: 7 },
    {},
    #{ "a": 8, "é": 9 },
    #{ "é": 10, "a": 11, "ab": "x" }
]
for round in 0..2 {
    for shape in shapes {
        println([round, shape.a ?? "-", shape.ab ?? "-", shape.abc ?? "-"])
    }
}

// a map written while something else holds it, and one nothing holds
fn both(n: Any) = {
    let mut now: Any = #{ "n": 0 }
    let mut seen: Any = []
    for i in 0..n {
        seen = seen + [now]
        now = map_set(now, "n", i)
        now = map_set(now, "k" + to_string(i % 2), i)
    }
    [seen, now, len(map_keys(now)), map_has_key(now, "k1")]
}
println(both(4))
fn total(xs: Any) = { let ys: Any = map(xs, (x) => x * 2); fold(ys, 0, (sum, y) => sum + y) }
println([total([1, 2, 3]), total([])])
report("fold", () => total([1, "two", ()]))
report("map_set", () => { let m: Any = 5; map_set(m, "k", 1) })
