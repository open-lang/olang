// a function's type parameter inside it, and a union with a record shape
fn first_of<T>(xs: [T]) -> T = {
    let first: T = xs[0]
    let same = (x: T) -> T => x
    fn inner(y: T) -> T = y
    fn own<T>(z: T) -> T = z
    println(own("own"))
    inner(same(first))
}
println(first_of([1, 2]), first_of(["a"]))

fn b_of(x: { b: Int } | ()) -> Int | () = if x == () => () else => x.b
println(b_of({ b: 4 }), b_of(()))
