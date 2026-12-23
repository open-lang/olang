// A list that is only ever empty: its items have no kind, and indexing it
// still stops the program.
fn total_length(rows) = {
  let mut total = 0
  for i in 0..=len(rows) { total = total + len(rows[i]) }
  total
}

println("before")
println(total_length([]))
println("not reached")
