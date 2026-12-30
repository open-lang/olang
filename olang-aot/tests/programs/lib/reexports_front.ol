// a module that uses what it re-exports: `len` stays the builtin, `two`
// the import made first, and `later` the function declared below
use reexports_other { two }
share use reexports_inner { one, two, size as len, one as later, Hue }
share use reexports_other { * }
share let four = one() + 3
share fn later() = 10
share fn all() = [one(), two(), five(), later(), len("abc"), Cold(2)]
