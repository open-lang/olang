// A file shares a name equal to its own, and other files share it again:
// the name is what was shared, never the file's module.
use lib.palette { hue, shade }
use lib.hue
use lib.front { hue as front_hue, shade as front_shade, low, palette }
use lib.every { hue as every_hue, shade as every_shade, dim }
use lib.swapped { hue as light, shade as darken }
use lib.other.hue { hue as other_hue }

fn call(f) = f()
println(["one step", hue(1), shade, call(() => hue(2)), [1, 2] |> map(hue)])
println(["two steps", front_hue(1), front_shade, low(10), palette, call(() => front_hue(front_shade))])
println(["all of it", every_hue(1), every_shade, dim(10)])
println(["renamed", light, darken(10)])
println(["another file", other_hue(2), call(() => other_hue(hue(1)))])
println(["by module", front.hue(1), front.shade, front.palette])

fn plain_first() = {
    use lib.shade
    use lib.hue
    use lib.palette { hue, shade }
    [hue(1), shade]
}
fn listed_first() = {
    use lib.front { hue, shade }
    use lib.other.hue
    [hue(1), shade]
}
println(["in functions", plain_first(), listed_first()])
