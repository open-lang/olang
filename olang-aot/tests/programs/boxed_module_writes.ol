// A `use`d module may write its parameters and plain `let`s (only the
// entry file is held to `mut` before it runs); the run writes them.
use lib.rebind { bump, twice }
println(bump(1))
println(twice([1, 2]))
