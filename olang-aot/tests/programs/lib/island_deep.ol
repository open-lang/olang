fn inner(a: Int, b: Int) = {
    let q = a * 10
    q / b
}
fn middle(a: Int, b: Int) = {
    let s = a + 1
    inner(s, b)
}
share fn outer(a: Int, b: Int) = {
    let t = a * 2
    middle(t, b)
}
