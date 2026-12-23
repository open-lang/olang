let boxed_marker = 0..3
let sizes = [1, 2, 3]
fn pick(k) = (if k > 5 => {
  let extra = 1
  extra
} else => 2) + sizes[k + 2]
println(pick(0))
println(pick(1))
