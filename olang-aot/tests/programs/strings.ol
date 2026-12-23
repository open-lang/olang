let name = "olang"
let n = 3
println(`hello ${name}, ${n} times, ${1.5} and ${true}`)
let s = name + " " + "rocks"
println(s)
println(len("héllo"))
println("abc" < "abd")
println("b" > "abc")
println(name == "olang")
println(name != "olang")
println(to_string(42) + to_string(0.5))
let mut acc = ""
for i in 0..3 { acc = acc + to_string(i) }
println(acc)
print("no newline")
println("")
println(`quote " and backslash \\ done`)
