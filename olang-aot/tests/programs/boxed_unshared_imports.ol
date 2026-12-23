// A name that a file of the program's does not share is an error at the
// `use` that lists it, in each way a `use` can be written. A `meta fn`
// is not a value, and importing one is no error.
use lib.shares { area, twice, Shape }
use lib.shares_front { own, size, twice as double, is_match }
use lib.shares_all { twice, unit }
use lib.deep.nested { shown }

fn message(f) = match attempt(f) { Ok(v) => "no error: ${v}", Err(e) => e }

fn by_name() = {
    use lib.shares { hidden }
    hidden()
}
fn second_of_two() = {
    use lib.shares { area, secret }
    secret
}
fn renamed() = {
    use lib.shares { hidden as shown_here }
    shown_here()
}
fn a_type() = {
    use lib.shares { Kept }
    1
}
fn from_a_pattern() = {
    use lib.shares { wide }
    wide
}
fn nowhere() = {
    use lib.shares { are }
    1
}
fn nested_folder() = {
    use lib.deep.nested { shown, unshown }
    unshown()
}
fn through_a_front() = {
    use lib.shares_front { hidden }
    hidden()
}
fn front_under_old_name() = {
    use lib.shares_front { unit }
    unit
}
fn front_of_olang() = {
    use lib.shares_front { no_such_name }
    1
}
fn through_all() = {
    use lib.shares_all { secret }
    secret
}
fn macro_too() = {
    use lib.shares { twice as again, nowhere }
    1
}
// its own `use` fails, each time it is asked for
fn a_file_that_fails() = {
    use lib.shares_wrong { unreached }
    unreached()
}

println(area(2, unit), own(), size, is_match("a", "a"), shown(), Dot)
println(@twice(4))
for f in [by_name, second_of_two, renamed, a_type, from_a_pattern, nowhere, nested_folder] {
    println(message(f))
}
for f in [through_a_front, front_under_old_name, front_of_olang, through_all, macro_too] {
    println(message(f))
}
println(message(a_file_that_fails))
println(message(a_file_that_fails))
