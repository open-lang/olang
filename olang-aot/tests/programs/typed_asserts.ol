// assertions that hold
fn sq(n) = n * n
assert_eq(sq(3), 9)
assert_eq(sq(2), 4.0)
assert_eq([1, 2], [1, 2], "lists")
assert_eq([], [])
assert_eq("a", "a")
assert_eq(#{"k": 1}, #{"k": 1})
assert_ne(sq(2), 5)
assert(sq(2) == 4)
assert_true(sq(1) == 1, "one")
assert_false(sq(1) == 2)
fn checked(n) = {
    assert(n >= 0, "negative")
    n + 1
}
println(checked(4))
