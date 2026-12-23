// A struct, a variant and an alias whose names same_types_b.ol has too.
share type Entry = struct { id: Int }
share type State = enum { Open, Shut(Int) }
share type Key = Int
share let first_entry = Entry { id: 100 }
share fn open_a() = Open
share fn shut_a(n) = Shut(n)
share fn state_a(s) = match s { Open => "open a", Shut(n) => `shut a ${n}`, _ => "not a's" }
share fn key_a(k: Key) = k
