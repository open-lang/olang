// `spawn { ... }` runs its block in the task, not before it.
let inbox = chan.new()
let t = spawn {
    match attempt(() => chan.recv(inbox)) {
        Ok(v) => "got " + to_string(v),
        Err(e) => "stopped: " + e,
    }
}
time.sleep(20)
println(task.interrupt(t, "shutting down"))
println(unwrap(task.join(t)))
let slow = spawn { time.sleep(200); "late" }
println(task.join_timeout(slow, 5))
println(task.join(slow))
let c = chan.new()
let k = 3
let producer = spawn {
    for i in range(0, k) { chan.send(c, i * 10) }
    chan.close(c)
}
let mut got = []
loop {
    match chan.recv(c) {
        Ok(v) => got = got + [v],
        Err(_) => break
    }
}
task.join(producer)
println(got)
