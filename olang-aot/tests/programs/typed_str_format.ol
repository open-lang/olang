// str.pad_start, str.pad_end, str.fixed and str.lines
println(str.pad_start("ab", 5, "xy"))
println(str.pad_end("é", 3, "-") + "|")
println(str.pad_start("abc", 2, "x"))
println(str.pad_end("a", 4, "") + "|")
println(str.pad_start("7", 3, "0"))
println(str.pad_end("", 3, "ab") + "|")
println(str.pad_start("x", 4, "日本"))
for v in [2.345, -0.001, 0.125, 1.0e20, 3.0, -2.5] {
    println(str.fixed(v, 2))
}
println(str.fixed(7, 0), str.fixed(-7, 3), str.fixed(123456789, 1), str.fixed(1.5, 0), str.fixed(2.5, 0))
println(str.fixed(0.1, 20))
println(str.lines("a\nb\r\nc\n"))
println(str.lines(""))
println(str.lines("\n"))
println(str.lines("x\r"))
println(str.lines("one\n\ntwo"))
println(len(str.lines("p\nq")))
