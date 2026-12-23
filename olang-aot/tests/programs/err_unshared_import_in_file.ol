// So does one in a file the program imports, once that file has run as
// far as its `use`.
println([1, "before"])
use lib.shares_wrong { unreached }
println("after")
