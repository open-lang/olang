// An import never takes the place of a name the program binds.
println([1, "a"])
let mut one = 4
one = one + 1
println(one)
use lib.rebinds { two, one }
println("not reached")
