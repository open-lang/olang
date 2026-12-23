// Found by the fuzzer: an error raised in a statement after a call in it
// returned names the statement's line, not the last line the callee ran.
fn grow(x) = {
    let y = x * 2.0
    y * 1e300
}
println(typeof(grow))
println(math.trunc(grow(3.0)))
