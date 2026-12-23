// Found by the fuzzer: libm calls on constants give what the run's libm
// gives, not the C compiler's folded value. The digits are the platform
// libm's (glibc and Apple's differ in the last place), so there is no
// recorded .out: tools/differential.sh compares it with `olang run` on the
// machine that runs it.
println(math.cos(-39.80))
println(math.cos(-39.80) * 2.24)
println(math.sin(1e10))
