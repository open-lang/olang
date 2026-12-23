// Loaded with runtime.load_module by the boxed_loaded_* and err_loaded_*
// programs: nothing imports it, so the compiler never sees it.
share type Box = struct { w: Int, h: Int }
share trait Area { fn area(self) -> Int }
impl Area for Box { fn area(self) -> Int = self.w * self.h }

let factor = 3
fn step(n) = n * factor

share fn make(w, h) = Box { w: w, h: h }
share fn area_of(b) = b.area()
share fn small(n) = step(n) + 1
share fn count(n) = {
    let mut total = 0
    for i in 0..n { total = total + i * i % 7 }
    total
}
share fn opt(a, b = 10) = a + b
share fn typed(n: Int) -> Int = n + 1
share fn adder(k) = (x) => x + k
share fn each(f, xs) = xs |> map((x) => f(x))
share fn total(f, xs) = fold(xs, 0, (acc, x) => acc + f(x))
share fn caught(f) = match attempt(() => f(1)) { Ok(v) => ["ok", v], Err(e) => ["err", e] }
share fn reads(path) = fs.exists(path)
share fn down(n) = if n == 0 => 0 else => 1 + down(n - 1)
share fn ping(f, n) = if n == 0 => 0 else => 1 + f(n - 1)
share fn broken(xs) = {
    let i = len(xs) + 2
    xs[i]
}
share fn deep_broken(n) = if n == 0 => broken([1]) else => 1 + deep_broken(n - 1)
share fn calls_back(f) = {
    let got = f(1)
    got + 1
}
