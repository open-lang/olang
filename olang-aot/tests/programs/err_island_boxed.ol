// err_island.ol in a boxed program (the `use` of olang's `fs` keeps it
// boxed): the error inside the typed island lists the island's frames.
use fs { basename }
use lib.island_deep { outer }
println(outer(1, 2))
println(outer(1, 0))
