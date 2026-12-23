// shapes for typed_modules.ol
println("geo loads")
let base = 10
share let scale = 3
share let names = ["square", "strip"]

fn helper(x) = x * scale

share fn area(w, h) = helper(w) * h + base

share fn twice(f, x) = f(f(x))

share fn adder(k) = (x) => x + k

share fn ratio(a, b) = {
    let total = a + b
    a / total
}
