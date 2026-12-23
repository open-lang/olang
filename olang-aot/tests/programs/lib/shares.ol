// What a file shares and what it keeps to itself, for the import tests.
share fn area(w, h) = w * h
share let unit = 10
share let (wide, tall) = (3, 4)
share type Shape = enum { Circle(Int), Dot }
meta fn twice(e) = `(${e}) + (${e})`
fn hidden() = unit
let secret = 3
type Kept = { x: Int }
