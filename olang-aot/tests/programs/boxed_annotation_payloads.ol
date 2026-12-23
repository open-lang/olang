// What a Result's sides are declared as, and types olang makes itself.
type Pair = (Int, Int)
fn said(f) = match attempt(f) {
    Ok(v) => println("took " + show(v)),
    Err(e) => println(show(e))
}
fn pair(x) -> Result<Pair, String> = Ok(x)
fn mode(m) -> Result<"a" | "b", String> = Ok(m)
fn failed(e) -> Result<Int, (Int, String)> = Err(e)
fn bare(x: "a") = x
fn send(c: Channel) = 1
said(() => pair((1, 2)))
said(() => pair((1, 2, 3)))
said(() => mode("b"))
said(() => mode("c"))
said(() => failed((1, "x")))
said(() => failed("x"))
said(() => bare(Ok("a")))
said(() => send(chan.new()))
said(() => send(3))
// a generic function inside another keeps its type parameter
fn outer(n) = {
    fn put<T>(x: T) -> T = x
    put(n)
}
println(show([outer(3), outer("a")]))
