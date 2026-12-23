// A name read by a function, a lambda or a method before the statement
// that binds it has run is undefined, an imported one too.
let boxed_marker = 0..3
type Point = struct { x: Int }
trait Moved { fn moved(self) }
impl Moved for Point { fn moved(self) = self.x + offset }
fn direct() = limit
fn shown() = `limit ${limit}`
fn maybe(n) = if n > 0 => limit + n else => 0
fn import() = after()
let held = () => limit
println(attempt(direct))
println(attempt(held))
println(attempt(shown))
println([maybe(0), attempt(() => maybe(1))])
println(attempt(() => Point { x: 1 }.moved()))
println(attempt(import))
let limit = attempt(() => limit)
println(limit)
let limit = 10
let offset = 5
use lib.early_reads { before, after }
println([direct(), held(), maybe(1), Point { x: 1 }.moved()])
println(shown())
println([before, import()])
