// A typed island whose functions give a value of several kinds: the
// boxed caller gets the one it turns out to be.
use lib.island_mixed { half_or_more, flag_or_num, grow }
println(half_or_more(4), half_or_more(3))
println(flag_or_num(9), flag_or_num(2), flag_or_num(-4))
println(grow(2), grow(-3))
println(attempt(() => half_or_more(1)))
