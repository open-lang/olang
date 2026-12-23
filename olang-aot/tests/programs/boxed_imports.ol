// Names taken from olang's own modules, a module's function read above
// its declaration, and a function a module does not share.
use str { to_upper }
use lib.early
use lib.shapes
println(to_upper("abc"))
println(early.kind())
println(early.hidden_use())
println(is_err(attempt(() => shapes.hidden)))
