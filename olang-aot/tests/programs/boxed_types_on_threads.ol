// Each thread has an interpreter of its own, which learns the program's
// types in the order they are declared: one of a name declared again, and a
// struct whose field is of a type that is.
type Id = Int
type Row = { id: Id, name: String }
type First = struct { id: Id }
fn check(code) = match attempt(() => meta.eval(code)) { Ok(v) => "ok " + to_string(v), Err(e) => "no" }
fn on_thread(code) = unwrap(task.join(spawn { check(code) }))
let inbox = chan.new()
let early = spawn {
    let before = check("type E = struct { n: Int } \n E { n: 1 }.n")
    let _go = chan.recv(inbox)
    [before, check("2 + 3")]
}
println(First { id: 7 }.id)
println(match attempt(() => First { id: "x" }) { Ok(v) => "made", Err(e) => "refused" })
println(on_thread("let r = 4 \n r * 2"))
let rows = map(0..4, (n) => spawn { let r: Row = { id: n, name: "row " + to_string(n) }; check(to_string(n) + " + 1") + " " + r.name })
for r in rows { println(unwrap(task.join(r))) }
chan.send(inbox, 1)
println(unwrap(task.join(early)))
