// A name two imports bind is the later one's; the names asked for are
// bound after the module's own name.
use lib.typed_same { same }
use lib.typed_same2
println(same(1))
println(other)
println(typed_same2.same(1))
fn reads() = same(2) + other
println(reads())
