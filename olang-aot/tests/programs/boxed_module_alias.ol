// `use m as x` binds the module's namespace under another name.
use lib.shapes as sh
use lib.shapes as again { UNIT_SIDE as side }
use base64 as b
println(sh.square_area(4))
println(map([1, 2], sh.square_area))
println(again.square_area(side))
println(b.encode("hi"))
