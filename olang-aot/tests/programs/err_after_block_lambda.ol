let boxed_marker = 0..3
let sizes = [1, 2, 3]
println(map([0, 1], (k) => (match k { 9 => 2, _ => {
  let extra = 1
  extra
} }) + sizes[k + 2]))
