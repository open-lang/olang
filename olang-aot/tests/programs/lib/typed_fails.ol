// errors for typed_modules_error.ol
share fn pick(xs, i) = {
    let n = len(xs)
    xs[i] + n
}

share fn apply(xs) = map(xs, (x) => 10 / x)
