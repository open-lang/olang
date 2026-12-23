// Boxed code: a variable holding two kinds, stdlib calls, closures.
let mut x = 1
println(x)
x = "one"
println(x)
let parts = str.split("a,b,c", ",")
println(parts)
println(len(parts))
println(typeof(parts))
let doubled = map([1, 2, 3], (n) => n * 2)
println(doubled)
let k = 10
let add_k = (n) => n + k
println(filter(map(range(0, 6), add_k), (n) => n % 2 == 0))
println(fold([1, 2, 3, 4], 0, (acc, n) => acc + n))
let big = 4611686018427387903
println(big + 1)
println(1.5 + 2)
println(`n=${x} k=${k} f=${2.5}`)
let t = (1, "a", true)
println(t)
let r = { name: "ada", age: 36 }
println(r.name)
println(r)
let m = #{ "a": 1, "b": 2 }
println(m.b)
println(m.c ?? "none")
fn describe(v) = match v {
    0 => "zero",
    1 | 2 => "small",
    n if n < 0 => "negative",
    _ => "big"
}
for v in [0, 2, -3, 9] { println(describe(v)) }
fn safe_div(a, b) = if b == 0 => Err("divide by zero") else => Ok(a / b)
fn twice_div(a, b) = {
    let q = safe_div(a, b)?
    Ok(q * 2)
}
println(twice_div(10, 2))
println(twice_div(1, 0))
match twice_div(8, 4) {
    Ok(v) => println(`ok ${v}`),
    Err(e) => println(`err ${e}`)
}
let caught = attempt(() => [1, 2][5])
println(caught)
fn greet(name, greeting = "hello") = `${greeting}, ${name}`
println(greet("bo"))
println(greet("bo", "hi"))
let mut total = 0
for i in 1..=10 { total = total + i }
println(total)
let mut i = 0
while i < 3 {
    i = i + 1
    if i == 2 => continue
    println(i)
}
let nums = [3, 1, 2]
println(sort(nums))
println(json.stringify(#{ "a": [1, 2] }))
// a function with a default, called by the stdlib with fewer arguments
fn scaled(x, by = 10) = x * by
println(map([1, 2], scaled))
