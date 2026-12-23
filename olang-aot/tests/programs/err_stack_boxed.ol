// An uncaught error in boxed code lists the call stack `olang run` lists:
// through lambdas, a stdlib callback and another module, after an earlier
// error was caught.
use lib.fails { ratio }
fn risky(x) = ratio(10, x)
fn safe() = attempt(() => risky(0))
fn apply_all(xs) = map(xs, (x) => risky(x))
fn run() = {
    println(safe())
    println(apply_all([1, 2]))
    apply_all([1, 0])
}
println(json.stringify(#{ "a": 1 }))
run()
