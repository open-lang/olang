// A name a program both imports and binds is what was bound last where it
// is read, and a binding writes nothing in the file it came from.
use lib.rebinds { one, two as second, limit }
use lib.rebinds_reader { limit_here, one_here }

println([one(), second(), limit, "imported"])
fn read() = limit
println(read())
let limit = read() + 1
println([limit, read(), limit_here(), one_here()])

fn early() = one()
println(early())
fn one() = 10
println([one(), early()])

let mut second = [second()]
second = second + [limit]
println(second)

// an import that takes everything leaves the program's own names
let two = "mine"
use lib.rebinds { * }
println([two, limit, one()])
println(rebinds.two())

// one that lists such a name is refused, unless under another
println(attempt(() => {
  let two = 5
  use lib.rebinds { two }
  two
}))
fn aliased() = {
  let two = 5
  use lib.rebinds { two as imported }
  [two, imported()]
}
println(aliased())

// in a function: a parameter stays what it is, but for a lambda made after
// the import; a name from a pattern does not
fn parameter(limit) = {
  use lib.rebinds { limit }
  let later = () => limit
  [limit, later()]
}
println(parameter(5))
fn matched(value) = match value {
  limit => {
    use lib.rebinds { limit }
    limit
  }
}
println(matched(5))
fn everything(two) = {
  use lib.rebinds { * }
  [two, limit]
}
println(everything(6))

use lib.rebinds { Light }
println([Red, Green(2)])
