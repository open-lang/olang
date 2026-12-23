// Counted loops over lists of 0s and 1s: a byte per element, the indexes
// proved in bounds before the loop.
fn mark_all(count) = {
  let mut flags = map(0..count, (i) => 0)
  for i in 0..count { if i % 3 == 0 => { flags[i] = 1 } }
  flags
}

fn total(flags) = {
  let mut sum = 0
  for i in 0..len(flags) { sum = sum + flags[i] }
  sum
}

// The loop may start below 0 or end past the list: the checked copy runs.
fn total_to(flags, from, to) = {
  let mut sum = 0
  for i in from..to { if i >= 0 && i < len(flags) => { sum = sum + flags[i] } }
  sum
}

// A neighbour of each written flag keeps its value: a store is one byte.
fn alternate(count) = {
  let mut flags = map(0..count, (i) => 1)
  for i in 0..count { if i % 2 == 1 => { flags[i] = 0 } }
  let mut pattern = 0
  for i in 0..count { pattern = (pattern * 2 + flags[i]) % 1000003 }
  pattern
}

let flags = mark_all(100)
print(total(flags))
print(total_to(flags, -5, 120))
print(alternate(37))
print(total(mark_all(0)))
