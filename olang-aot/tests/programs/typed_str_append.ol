// `s = s + t` builds a string in place only when nothing else holds it.
let mut s = ""
for i in 0..2000 {
    s = s + to_string(i % 10)
}
println(str.length(s))
println(str.substring(s, 0, 25))
let kept = s
s = s + "!"
println(str.length(kept))
println(str.length(s))
s = s + s
println(str.length(s))

fn build(n) = {
    let mut out = "["
    for i in 0..n {
        out = out + `${i},`
    }
    let snapshot = out
    out = out + "]"
    `${snapshot} ${out}`
}
println(build(5))
