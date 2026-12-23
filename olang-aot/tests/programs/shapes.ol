// records of several shapes in one list: printed, read by field (a field
// some shapes lack reads as ()), and joined by if and list literals
fn op_at(i: Int, x: Float) = {
    let k = i % 3
    if k == 0 => { op: "rect", x: x, w: 4.5, fill: "danger" }
    else if k == 1 => { op: "text", x: x, text: "hi", size: 12 }
    else => { op: "circle", cx: x, r: 2.0 }
}
let mut ops = [{ op: "line", x: 0.5, w: 1.0, size: 3 }]
for i in 0..5 { ops = ops + [op_at(i, to_float(i))] }
println(ops)
let mut widest = 0.0
let mut sizes = 0
for d in ops {
    widest = max(widest, (d.x ?? d.cx) + (d.w ?? 0.0))
    sizes = sizes + (d.size ?? 0)
    println(d.op + " " + (d.fill ?? "none") + " " + (d.text ?? "-"))
}
println(widest)
println(sizes)
let text_ops = [op_at(1, 2.0), op_at(4, 3.0)]
println(text_ops)
println(to_float(text_ops[0].size))
println(ops[2]["text"])
println(ops[0] == ())
println(len(ops))
// a list whose shapes grow on a later pass (one comes from a call)
fn label_op(x: Float, content: String, size: Int = 12) = { op: "text", x: x, text: content, size: size }
fn widest_text(drawn_ops) = {
    let mut widest = 0.0
    for drawn in drawn_ops {
        if drawn.op == "text" => { widest = max(widest, drawn.x + to_float(len(drawn.text) * (drawn.size ?? 12)) / 2.0) }
    }
    widest
}
println(widest_text([{ op: "circle", cx: 1.0, r: 2.0 }, label_op(3.0, "Failed"), { op: "rect", x: 0.0, w: 3.0 }]))
