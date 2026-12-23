share let UNIT_SIDE = 1
let hidden = 41
share fn square_area(side) = side * side + hidden - 41
share fn counter() = {
    let mut n = 0
    for _ in 0..3 { n = n + UNIT_SIDE }
    n
}
let mut runs = 0
share fn tally(xs) = {
    let mut seen = 0
    let count = (x) => {
        seen = seen + x
        seen
    }
    runs = runs + 1
    [map(xs, count), seen, runs]
}
