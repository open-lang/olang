// olang's own modules taken every way a `use` allows: by name, under
// another name, all of it, as `std.m`, and inside a function. `re` and
// `toad` are not in the olang the compiler itself is built with. Two
// files that take different builtins under one name each keep their own,
// and `gg`'s `plot` does not take the name of the module `plot`. A name
// taken here that is also a module's (`random`) is this file's alone.
use re { is_match, find as find_first }
use toad { volume }
use std.math { * }
use str
use re
use gg { * }
use random { random, seed as fs }
use lib.import_reader { read_name, to_upper as loud }
use lib.import_matcher { digits_out, die }

fn nested(s) = {
    use re { split as pieces }
    use std.str { to_lower as quiet }
    pieces("[,;]", quiet(s))
}

fn nested_all(s) = {
    use str { * }
    trim(s)
}

println(is_match("a+", "caat"))
println(find_first("[0-9]+", "ab12"))
println(typeof(volume))
println(sqrt(16.0))
println(str.to_upper("four"))
println(re.is_valid("("))
println(typeof(plot), typeof(aes))
fs(7)
println(typeof(random()), die())
println(read_name())
println(loud("up"))
println(digits_out("a1b22"))
println(map(["A,b;C", "d"], nested))
println(nested_all("  x "))
// a name the module lacks is an error at the `use`, read or not
println(is_err(attempt(() => {
    use re { no_such_name }
    1
})))
println(is_err(attempt(() => {
    use heap { no_such_name }
    1
})))
