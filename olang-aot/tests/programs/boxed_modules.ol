// Boxed code across modules: `use` with names and as a namespace.
use lib.shapes { square_area, UNIT_SIDE }
use lib.shapes
println(square_area(4))
println(UNIT_SIDE)
println(shapes.counter())
println(map([1, 2], shapes.square_area))
println(shapes.tally([1, 2, 3]))
println(shapes.tally([4]))
