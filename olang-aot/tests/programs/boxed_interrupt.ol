// task.interrupt stops compiled loops and calls in a task.
fn worker() = { let mut n = 0; while true { n = n + 1 }; n }
let t = spawn worker()
time.sleep(20)
task.interrupt(t, "restart")
println(show(task.join(t)))

fn spin(n) = if n < 0 => n else => spin(n + 1)
let t2 = spawn spin(0)
time.sleep(20)
task.interrupt(t2)
println(show(task.join(t2)))

fn forever() = { let mut k = 0; for i in 0..1000000000000 { k = k + i }; k }
let t3 = spawn forever()
time.sleep(20)
task.interrupt(t3, "enough")
println(show(task.join(t3)))
