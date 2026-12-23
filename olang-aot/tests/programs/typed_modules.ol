// functions, lets and lambdas from other files, compiled typed
use lib.typed_util
use lib.typed_geo
use lib.typed_geo { area, scale as k }

println(typed_geo.area(2, 3))
println(area(1, 1))
println(k)
println(typed_util.big(4))
println(typed_geo.scale)
println(typed_geo.names)
println(typed_geo.twice((x) => x + 1, 5))
let add5 = typed_geo.adder(5)
println(add5(1))
println(map([1, 2, 3], typed_util.big))
println(typed_util.sum([1, 2, 3, 4]))
println(typed_geo.ratio(1.0, 3.0))

fn uses_import(n) = area(n, 2) + k
println(uses_import(3))
