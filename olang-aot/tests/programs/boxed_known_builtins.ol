// Builtins compiled code calls by number: the answers and errors of the
// engine's, on the kinds answered in place and on the others.
type Point = struct { x: Int, y: Int }
type Shade = enum { Dark, Light(Int) }

fn report(label: Any, f: Any) = println(label + ": " + show(attempt(f)))

let point: Any = Point { x: 1, y: 2 }
let big: Any = 4611686018427387904
let values: Any = [1, big, 1.5, -0.0, 1e300, "a\"b", "", true, false, (), [1, "a"], (1, 2), #{ "k": 1 }, { a: 1 },
    point, Dark, Light(3), Ok(1), Err("no"), 0..3, len]
for v in values { println([typeof(v), show(v), to_string(v)]) }
println(typeof((x) => x))
let mut kind: Any = typeof(1)
kind = kind + "eger"
println([kind, typeof(1), typeof(1) == typeof(2)])

println([to_float(3), to_float(-3), to_float(2.5), to_float(big), to_float(" 4.5 ")])
report("to_float text", () => to_float("four"))
report("to_float list", () => to_float([1]))

fn larger(a: Any, b: Any) = max(a, b)
println([larger(1, 2), larger(2, 1), larger(-5, -6), larger(1, 1.0), larger(1.0, 1), larger(1.5, 1), larger(1, 1.5)])
println([larger(big, 1), larger(big, 1e300), larger(9007199254740993, 9007199254740992.0)])
println([larger("a", "b"), larger(true, false), max([3, 9, 2]), max(1, 5, 3)])
report("max kinds", () => larger(1, "a"))
report("max one", () => max(1))
report("max mix", () => max([1], 2))
report("max empty", () => max([]))

fn has(xs: Any, x: Any) = contains(xs, x)
println([has([1, 2], 2), has([1, 2], 1.0), has([1.0], 1), has([1, 2], 3), has([], 1), has([()], ()), has([1], ())])
println([has(["a", "b"], "b"), has([[1], [2]], [2]), has([#{ "a": 1 }], #{ "a": 1 }), has([point], Point { x: 1, y: 2 })])
println([has(map(0..1000, (i) => i), 999), has(map(0..1000, (i) => i), 1000), has([Dark], Dark), has([true], true)])
report("contains string", () => has("abc", "a"))
report("contains function", () => has([len], len))
report("contains function after", () => has([1, len], 1))

let table: Any = #{ "a": 1, "none": (), "1": "one", "true": "yes" }
fn look(m: Any, k: Any) = map_get_or(m, k, "default")
println([look(table, "a"), look(table, "b"), look(table, "none"), look(table, 1), look(table, true), look((), "a")])
println([look({ a: 5 }, "a"), look({ a: 5 }, "b"), look(point, "y"), look(point, "z")])
report("map_get_or list", () => look([1], "a"))
report("map_get_or key", () => look(table, [1]))
println([unwrap_or(Ok([1]), 0), unwrap_or(Err("e"), [2])])
report("unwrap_or", () => unwrap_or(5, 0))
println([map_len(table), map_len({ a: 1 }), map_len(point), map_len(#{})])
report("map_len", () => map_len([1]))

report("typeof arity", () => typeof(1, 2))
report("contains arity", () => contains([1]))
report("map_get_or arity", () => map_get_or(table, "a"))

// through a pipe, through a value, and a name of the program's own
println([[1, 2] |> contains(2), 5 |> typeof, 2 |> max(7)])
let calls: Any = [typeof, show, to_float]
println(map(calls, (f) => f(1)))
fn shadowed(max: Any, show: Any) = [max(1, 2), show(3)]
println(shadowed((a, b) => a - b, (x) => x * 10))
fn inner() = { let typeof = (x) => "mine"; typeof(1) }
println(inner())
