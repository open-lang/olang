// Found by the fuzzer: Floats print as olang prints them (an exact tie at
// the shortest length rounds up). The libm half of this fuzzer find is in
// tests/platform/typed_libm_constants.ol: its digits are the platform's.
let a = -9995937931419732.0
println(a / 10.0)
println(999593793141973.25)
println(0.125)
println(2.5e-5)
let v9 = ((((1e-300 * 1e-300) - (589.257965 / -4.0)) + ((1e10 * 406.206858) + (100.165777 + 19.97))) - 1e16)
println(`a${to_string(v9 / 10.0)}`)
