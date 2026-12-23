// An error inside a typed island lists the island's inner frames, as
// the run's call stack does.
use lib.island_deep { outer }
println(outer(1, 2))
println(outer(1, 0))
