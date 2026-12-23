// A Float is never NaN: math.pow of a negative to a fraction raises.
fn root(x, p) = math.pow(x, p)
println(root(4.0, 0.5))
println(root(-4.0, 0.5))
