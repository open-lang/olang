// uses typed_geo itself; loaded first by typed_modules.ol
use typed_geo { area }
println("util loads")
share fn big(n) = area(n, n)
share fn sum(xs) = fold(xs, 0, (acc, x) => acc + x)
