// An operation olang rejects for the kinds a value turns out to be.
fn pick(b) = if b => 1 else => "a"
println(pick(true) + 1)
println(pick(false) + 1)
