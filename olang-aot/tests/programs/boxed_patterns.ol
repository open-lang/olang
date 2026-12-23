type Shape = enum { Circle(Int), Rect(Int, Int), Dot }
fn area(s) = match s {
    Circle(r) => r * r * 3,
    Rect(w, 0) => 0,
    Rect(w, h) => w * h,
    Dot => 1,
    _ => -1
}
fn describe(v) = match v {
    Ok((a, b)) => "pair " + to_string(a + b),
    Ok([x]) => "one " + to_string(x),
    Ok([]) => "empty",
    Ok(()) => "unit",
    Err("gone") => "gone",
    Err(e) => "err " + show(e),
    (1, y) => "starts with 1, then " + show(y),
    [a, b, c] => "three " + show(a + b + c),
    true => "yes",
    _ => "other"
}
println([area(Circle(2)), area(Rect(3, 4)), area(Rect(5, 0)), area(Dot), area(7)])
for v in [Ok((1, 2)), Ok([5]), Ok([]), Ok(()), Err("gone"), Err(42), (1, "x"), [1, 2], [1, 2, 3], true, Ok([1, 2]), "z"] {
    println(describe(v))
}
let mut hits = 0
let c = chan.new()
for i in 0..1000 {
    match chan.try_recv(c) { Ok(x) => if x != () => { hits = hits + 1 }, Err(e) => () }
}
println(hits)
