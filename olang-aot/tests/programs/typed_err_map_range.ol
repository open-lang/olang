// `map(a..b, f)` is written inline, and its lambda still has a frame: an
// error in its block is placed there, though `columns` has no statements.
fn columns(rows, width) = map(0..width, (j) => {
    let row = rows[0]
    row[j]
})
println(columns([[1, 2]], 2))
println(columns([[1]], 2))
