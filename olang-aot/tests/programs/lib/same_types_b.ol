type Entry = struct { name: String, size: Int }
type State = enum { Open(Int), Shut }
type Key = String
share let named_entry = Entry { name: "b", size: 1 }
share fn open_b(n) = Open(n)
share fn shut_b() = Shut
share fn state_b(s) = match s { Open(n) => `open b ${n}`, Shut => "shut b", _ => "not b's" }
share fn key_b(k: Key) = k
