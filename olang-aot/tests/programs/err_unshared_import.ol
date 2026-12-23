// A name a file has but does not share stops the program at the `use`,
// although nothing reads it.
println([1, "before"])
use lib.shares { area, hidden }
println("after")
