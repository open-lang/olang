// Files that import each other are an error where the program asks for
// one of them, and it names the ring.
fn outcome(f) = match attempt(f) {
  Err(message) => [str.split(message, ":") |> first, len(str.split(message, " → "))],
  Ok(value) => [value]
}
println(outcome(() => {
  use lib.ring_a { a }
  a()
}))
// neither has loaded, so both run again
println(outcome(() => {
  use lib.ring_b { b }
  b()
}))
println(outcome(() => {
  use lib.ring_self { me }
  me()
}))
// two files may share a third, and a file may import its importer in a
// function
use lib.side_left { left }
use lib.side_right { right }
println(left() + right())
use lib.ring_late { start }
println(start())
