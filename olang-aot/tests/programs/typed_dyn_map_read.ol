// A map whose values are of several kinds: a missing key reads as ().
let p = #{ "running": true, "pp": #{ "cur": 3 }, "content-type": "csv" }
println(to_string(p.running))              // true
println(to_string(p.pp.cur))               // 3
println(to_string(p.live_id == ()))        // true: absent is ()
let key = "running"
println(to_string(p[key]))                 // true
println(p["content-type"] + " " + to_string(p["pp"]["cur"]))   // csv 3
println(to_string(p["gone"] ?? 0))         // 0
let q = #{ "n": 1, "s": "x" }
println(q.zz == ())
println(map_get(q, "zz") ?? "none")
println(q["n"])
