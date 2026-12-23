// Types of one name in several files: each is its own file's, and is
// there from its declaration on.
let boxed_marker = 0..3
println(attempt(() => Entry { size: 1 }))
type Entry = struct { size: Int }
println(Entry { size: 1 })
use lib.same_types_a { first_entry, open_a, shut_a, state_a, key_a }
use lib.same_types_b { named_entry, open_b, shut_b, state_b, key_b }
println([first_entry, named_entry])
let states = [open_a(), shut_a(1), open_b(2), shut_b()]
println(states)
println(map(states, state_a))
println(map(states, state_b))
println(attempt(() => key_a(1)))
println(attempt(() => key_a("one")))
println(attempt(() => key_b("one")))
println(attempt(() => key_b(1)))
type Entry = struct { size: Int, kind: String }
println(Entry { kind: "new", size: 2 })
println(attempt(() => Entry { size: 3 }))
println(attempt(() => Late))
type When = enum { Late, Early }
println([Late, Early])
