// Values of several kinds inside typed code: a variable, a result, a
// branch or a list item holding more than one kind.
fn describe(n) = if n > 0 => n else => "none"
println(describe(3))
println(describe(-1))
println(`got ${describe(0)} and ${describe(4)}`)
println(to_string(describe(5)) + "!")
println(describe(2) == 2)
println(describe(2) == 2.0)
println(describe(-2) == "none")
println(describe(-2) == 2)
println(describe(-2) != "none")

let mut x = 1
println(x)
x = "one"
println(x)
x = 2.5
println(x)
x = ()
println(x)
println(x == ())
x = [1, 2]
println(x)
x = { a: 1, b: "b" }
println(x)

// An Int or a Float: each operation computed for the kind it is.
fn total(xs) = {
    let mut acc = 0
    for v in xs {
        acc = acc + v
    }
    acc
}
println(total([1.5, 2.25]))
println(total([1, 2]))
println(total([]))

fn mean(xs) = {
    let mut s = 0
    let mut n = 0
    for v in xs {
        s = s + v
        n = n + 1
    }
    if n == 0 => () else => s / n
}
println(mean([1.0, 2.0, 4.5]))
println(mean([]))

let mut m = 10
m = m * 1.5
println(m)
println(m > 14)
println(m <= 15)
println(m - 1)
println(m % 4)
println(7 - m)

let mut w = "a"
w = w + "b"
println(w)
println(w < "b")

// A list of several kinds.
let mixed = [1, "two", 3.0, true, ()]
println(mixed)
for v in mixed {
    println(v)
}
println(mixed[1])
println(len(mixed))
println(mixed == [1, "two", 3.0, true, ()])
println(first(mixed))
println(last(mixed))

fn kind_of(v) = if v == () => "nothing" else => `${v}`
for v in mixed {
    println(kind_of(v))
}

fn pick(i) = {
    if i == 0 => {
        return 0
    }
    if i == 1 => {
        return "one"
    }
    [i]
}
println(pick(0))
println(pick(1))
println(pick(2))
let picks = map([0, 1, 2], (i) => pick(i))
println(picks)

// Inside a structure olang compares kinds strictly: 1 and 1.0 differ.
println([1, 2.5] == [1.0, 2])
println([1, 2.5] == [1, 2.5])
println({ v: describe(1) } == { v: describe(1) })
println({ v: describe(1) } == { v: describe(-1) })
println(1 == 1.0)
