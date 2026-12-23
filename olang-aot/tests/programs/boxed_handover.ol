// A value's last use hands it to the builtin; the caller's copy never changes.
fn with_dir(props) = map_set(props, "dir", "row")
fn text(key, content, props = #{}) = map_set(props, "text", content)
fn twice(m) = { let a = map_set(m, "a", 1)
  let b = map_set(a, "b", 2)
  b }
fn keep(m) = { let x = map_set(m, "k", 1)
  [m, x] }
fn looped(m) = { let mut out = []
  for i in 0..3 { out = out + [map_set(m, "i", i)] }
  out }
let base = #{ "x": 1 }
println(with_dir(base), base)
println(with_dir(#{ "y": 2 }))
println(text("k", "hi"), text("k", "hi", base), base)
println(twice(base), base)
println(keep(base))
println(looped(base))
let f = with_dir
println(map([base, #{}], f), base)
println(map([base], (p) => text("q", 1, p)), base)
