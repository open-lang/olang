# Types

A type annotation in olang is enforced. While the program runs, olang
checks each one at the boundary where it applies, on every tier. Before
it runs, the static checker (`olang check`, or the language server in
your editor) reports every violation it can prove.

Write the types of every function you name: each parameter and what it
returns. All the code in this book does. olang 1.x still runs a function
that leaves them out, without checking it. A project can ask `olang
check` to report each one ([strict typing](tooling.md#strict-typing)).
Types are planned to be required in 2.0, and code that is typed today
will be ready for it.

This chapter explains what to annotate, where annotations are checked,
what the checker can prove, and how to type a program that was written
without them.

Part of [the olang book](README.md) · [Language reference](language.md) ·
[Command-line tooling](tooling.md)

Blocks marked `no-run` show programs that fail on purpose.

## Table of contents

- [Annotations are promises](#annotations-are-promises)
- [What to annotate](#what-to-annotate)
- [Three rules](#three-rules)
- [Runtime enforcement](#runtime-enforcement)
- [The static checker](#the-static-checker)
- [Element types: where the checker goes deeper](#element-types-where-the-checker-goes-deeper)
- [Typing an existing program](#typing-an-existing-program)
- [What is not checked](#what-is-not-checked)

## Annotations are promises

An annotation says what a value will be, and olang holds the program to
it:

```olang
fn label(n: Int) -> String = `#${n}`
println(label(7))
```

Call `label("seven")` and the runtime refuses at the boundary, on every
tier, with the same message the static checker would have shown you in
the editor before you ran it:

```olang no-run
label("seven")
// Type error: parameter 'n' of label expects Int, got String
```

Annotations may appear on function parameters, return types, `let`
bindings, lambda parameters, and struct fields. The full grammar of
annotation forms (`Int`, `Float`, `String`, `Bool`, `[T]`, `(A, B)`,
`Map<K, V>`, function types, `Result<T, E>`, generics) is in
[the language reference](language.md#type-annotations).

## What to annotate

The convention in this book, and the one we recommend:

- Every named function gives a type to each parameter and to what it
  returns, in traits and `impl` blocks as well. `self` takes none.
- A function that returns nothing useful returns `()`.
- An empty list or map gets a type where it is bound, since there is
  nothing in it to say what it will hold.
- A lambda handed straight to a function such as `map` can leave its
  types out. The call says what it receives.
- `Any` is for a value that really can be anything, such as a field that
  holds whatever a user's JSON held.

```olang
type Order = struct { item: String, price: Float, paid: Bool }

fn unpaid(orders: [Order]) -> [Order] = orders |> filter((o) => !o.paid)

fn total(orders: [Order]) -> Float = orders |> fold(0.0, (sum, o) => sum + o.price)

fn by_item(orders: [Order]) -> Map<String, Float> = {
    let mut totals: Map<String, Float> = #{}
    for o in orders { totals = map_set(totals, o.item, (totals[o.item] ?? 0.0) + o.price) }
    totals
}

fn print_bill(orders: [Order]) -> () = println(`due: ${total(unpaid(orders))}`)

let orders = [
    Order { item: "tea", price: 2.5, paid: false },
    Order { item: "cake", price: 4.0, paid: true },
    Order { item: "tea", price: 2.5, paid: false },
]
print_bill(orders)           // due: 5.0
println(by_item(orders))     // #{"tea": 5.0, "cake": 4.0}
```

A function that works for any type takes a type parameter, which keeps
the connection between what goes in and what comes out:

```olang
fn first_or<T>(xs: [T], fallback: T) -> T = if len(xs) == 0 => fallback else => xs[0]

println(first_or([3, 4], 0))       // 3
println(first_or([], "none"))      // none
```

A value that may be missing is a union with `()`, and a value that may
have failed is a `Result`:

```olang
type User = struct { id: Int, name: String }

fn find(users: [User], id: Int) -> User | () = first(users |> filter((u) => u.id == id))
fn parse_id(text: String) -> Result<Int, String> = str.parse_int(str.trim(text))

let users = [User { id: 1, name: "ada" }]
println(find(users, 2) == ())      // true
println(parse_id(" 1 "))           // Ok(1)
```

## Three rules

1. **Containers check shallowly at runtime.** `List<Int>` promises "a
   List", verified in O(1) at the boundary: the runtime never walks a
   million elements to admit an argument. Element types are the static
   checker's concern
   ([below](#element-types-where-the-checker-goes-deeper)).

2. **`Int` and `Float` are strict.** An `Int` does not satisfy a `Float`
   annotation: there is no silent widening, at a parameter as at a
   struct field. Write `to_float(n)` when you mean it.

3. **Code without annotations is not checked.** Leaving a type out turns
   the check off at that place and nowhere else, so typing one function
   judges that function's boundaries.

## Runtime enforcement

Each annotation site checks at a specific moment:

- A **parameter** annotation checks each argument at the call boundary.
- A **return** annotation checks the value the function produces.
- A **`let`** annotation checks the bound value at the binding.
- A **struct field** annotation checks at construction.

```olang
type Point = struct { x: Float, y: Float }

fn dist(a: Point, b: Point) -> Float = {
    let dx: Float = a.x - b.x
    let dy: Float = a.y - b.y
    math.sqrt(dx * dx + dy * dy)
}

let d = dist(Point { x: 0.0, y: 0.0 }, Point { x: 3.0, y: 4.0 })
println(d)
```

Break any of those promises and the error names the site, the
expectation, and what actually arrived:

```olang no-run
fn half(n: Int) -> Int = n / 2
half(3.5)      // Type error: parameter 'n' of half expects Int, got Float

let count: Int = "many"
               // Type error: let binding 'count' expects Int, got String

Point { x: 1, y: 2.0 }
               // Type error: field 'x' of Point expects Float, got Int
```

Details worth knowing:

- **Every tier enforces identically.** The interpreter, the bytecode VM
  and the JIT accept the same values and give the same error text. The
  JIT compiles a function only when it can *prove* the return annotation
  is satisfied, and otherwise leaves it on the checking bytecode path. A
  program [compiled to machine code](native.md) checks its annotations
  too, and there they also decide speed: a function whose parameters are
  annotated with number types can become plain machine arithmetic.
- **Function annotations check callability and arity.** `f: (Int) ->
  Int` verifies the value is callable (a function or a builtin) and can
  be called with exactly the annotation's parameter count: a
  two-parameter lambda passed where `(Int) -> Int` is declared fails at
  the boundary (`expects (Int) -> Int, got a function taking 2
  parameters`), and a lambda with defaults satisfies any arity in its
  range. The parameter and return *types* inside the signature are the
  checker's territory; the callee's own annotations enforce themselves
  when it is called.

- **A tuple annotation checks the length.** `(Int, String)` accepts a
  tuple of two elements and refuses one of three (`expects (Int,
  String), got a 3-tuple`); the element types are the checker's, as a
  list's are.
- **`()` accepts only Unit**, so `x: Int | ()` is an Int or nothing, and
  refuses a String.
- **A lambda's return annotation is enforced** as a named function's:
  `(x) -> Int => …` checks what the lambda returns.

- **`Result<T, E>` checks the payload that is present.** Unlike a
  container, a Result holds exactly one payload, so the O(1) discipline
  allows one step more: an `Ok` value checks its payload against `T`,
  an `Err` against `E`. The check is shallow, one name comparison
  (`Result<List<Int>, E>` checks that an Ok payload is "a List").
  The error names the side that is wrong:

  ```olang no-run
  fn parse(s: String) -> Result<Int, String> = Ok(s)
  parse("x")
  // Type error: return value of parse expects Result<Int, String>, got Ok(String)
  ```

- **Literal types check by value.** An annotation can be a scalar
  literal: the value must equal it. Alone that is a constant
  assertion; in a union it is a lightweight enum, and the error names
  the value that arrived:

  ```olang no-run
  fn set_status(s: "open" | "in-progress" | "done") -> String = s
  set_status("cancelled")
  // Type error: parameter 's' of set_status expects "open" | "in-progress" | "done", got "cancelled"
  ```

- **Unions accept any branch.** `x: Int | String` admits an Int or a
  String and rejects everything else, at the same O(1) cost (branch
  count is annotation-sized). Branches keep their own rules: a
  `Result<Int, String> | Int` union applies the payload check when the
  value is a Result. A union containing an unenforceable branch (a
  generic parameter, a record shape) is unchecked as the program runs.
  `olang check` still reads the keys of a shape that may be missing:
  `x: { b: Int } | ()` with `map_get(x, "c")` is reported.

  ```olang no-run
  fn tag(x: Int | String) -> String = show(x)
  tag(true)
  // Type error: parameter 'x' of tag expects Int | String, got true
  ```

- **`Any` takes every value.** A field, parameter or return annotated
  `Any` accepts whatever arrives and is never checked, by the runtime or
  by `olang check`; it composes like any other type (`[Any]`,
  `Map<String, Any>`, `Result<Any, String>`), so a struct can declare a
  free-form field beside its checked ones:
  `type RunResult = struct { ok: Bool, value: Any }`.
- **Generic type parameters are erased.** In `fn first<T>(xs: List<T>)
  -> T`, the `T` has no runtime identity and is never checked, but the
  `List` base still is, and trait *bounds* on generics are enforced.
  Inside the function, a `let`, a lambda and a function declared there
  can use its `T` too.
- **Checks are precomputed.** The work happens once, at declaration, and
  a call pays one tag comparison per annotated site.

## The static checker

The static checker reports a broken promise before the program runs, in
the terminal or in the editor:

```bash
olang check
```

`olang check [paths]` walks every `.ol` file, and the same pass runs
inside `olang lsp`, so editors show these as error squiggles as you type
(see [Editors](editors.md)). It reports **no false positives**: a
diagnostic appears only when an annotation is provably broken.
Everything it cannot prove stays silent, and code without annotations is
never judged, which is the practical reason to write them.

What it proves:

- **Literal arguments against annotated parameters**: `f("hello")` when
  `f` declares `x: Int`.
- **Annotated bindings against known-type values**: `let x: Int =
  "nope"`, and the flow onward: a binding annotated `String` passed to a
  parameter annotated `Int` is flagged at the call.
- **Known return types**: a call to `fn mk() -> String` used where an
  `Int` is expected; and the reverse, a declared return contradicted by
  what the body provably produces (`fn g(x: Int) -> String = x * 2`).
  A function with no declared return type whose body is a literal has
  that literal's type: after `fn items() = [1, 2]`, `let x: String =
  items()` is reported.
- **Records where another kind is declared**: `f({ text: "" })` when `f`
  declares `x: String`.
- **Record literals against a shape**: with `type P = { a: Int }`,
  `let p: P = { a: "x" }` reports `field 'a' of let binding 'p' expects
  Int, got String`. A field the literal leaves out is not reported.
- **Unknown type names**: `x: Strng` is reported where it is written,
  with the name it resembles. A name nothing known resembles is reported
  when olang can read every module the file loads, at any depth, and none
  declares it. With a module it cannot read (a Rust extension's), it says
  nothing.
- **A module's value that reads a later function**: a file that `share`s
  something runs its statements in order when it is imported, so `share
  let table = [area]` above `fn area` is reported. A program's own
  functions are all declared before it starts.
- **Arity of calls to known functions**: too many arguments always, too
  few when the missing parameters have no defaults.
- **Struct literals against their declarations**: mirroring the
  runtime's construction check.
- **Element types inside container literals**: the next section.

Every diagnostic is positioned in the source, rendered with the line and
a caret, and carries one of two labels:

- *"this would fail at runtime"*: the runtime's own enforcement rejects
  this too, and the message is the runtime's error text **word for
  word**. The diagnostic you see in the editor is the error you would
  have hit.
- *"the annotation's promise is broken here"*: the runtime's shallow
  O(1) checks would let this run, but an annotation in the flagged chain
  is provably false.

`olang check` exits non-zero when anything is found. Command details
are in
[Tooling](tooling.md#olang-check).

## Element types: where the checker goes deeper

The runtime checks `List<Int>` shallowly; the checker checks the
elements. Container **literals** decompose
against their annotations element by element, with the path spelled out:

```olang no-run
let xs: List<Int> = [1, "a", 3]
// element 1 of let binding 'xs' expects Int, got String

let m: Map<String, Int> = #{ "a": 1, "b": "two" }
// value for key "b" of let binding 'm' expects Int, got String

let p: (Int, String) = (1, "a", 3)
// let binding 'p' expects a 2-element tuple, got 3 elements

type Config = struct { tags: List<String> }
Config { tags: ["a", 2] }
// element 1 of field 'tags' of Config expects String, got Int
```

Paths compose through nesting: `[[1], [2, "a"]]` against
`List<List<Int>>` reports `element 1 of element 1 of ...`. `Ok`/`Err`
literals decompose the same way (`Ok payload of let binding 'r' expects
Int, got String`), and beyond them the checker follows Results where
the runtime stops: `expr?` is known to carry the Ok payload's type, and
`match` arms narrow, in `match get() { Ok(v) => ..., Err(e) => ... }`
against a known `Result<Int, String>`, `v` is an `Int` and `e` a
`String` inside their arms.

Deep types also flow through the program: annotated bindings and known
return types carry their element structure, so passing a `List<String>`
binding to a parameter declared `List<Int>` is flagged with the full
types (`expects List<Int>, got List<String>`) even though no literal is
in sight.

The checker is conservative. An empty list satisfies
any element type; a list whose elements the checker cannot type stays
silent; a generic `List<T>` erases the element promise but keeps the
base. When the checker speaks, the annotation is provably false: there
is nothing to configure and nothing to suppress.

### Match exhaustiveness over enums and literal unions

A declared `enum` names its variants, so a `match` whose scrutinee is known
to be that enum (an annotated parameter or binding, or a value built from
one of its constructors) gets the same advisory warning when a variant has
no arm, for example ``match over `Sky` is not exhaustive: Rain has no arm``.

A union of literals declares exactly which values are admissible, so
when one is matched, the checker knows what "covering every case"
means. A `match` that misses a member gets an advisory warning naming
what's missing; an unguarded binding or `_` arm covers everything and
silences it; and a match whose arms cover *none* of the admissible
values is reported as a runtime error, because it fails on every run:

```olang no-run
fn advance(s: "open" | "active" | "done") -> String = match s {
    "open" => "active",
    "active" => "done"
}
// warning: match is not exhaustive: "done" has no arm
```

Or-patterns count member by member (`1 | 2 => "low"` covers both), and
guarded arms count for nothing: a guard may reject at runtime, so it
proves no coverage. Dynamic scrutinees (`String`, unannotated values)
are never judged.

## Typing an existing program

A program written without types can be typed a file at a time, and it
runs at every step along the way. This order finds the most mistakes
soonest:

1. Give the program's records names. `type Order = struct { ... }` checks
   every field when a value is built. An alias of a record shape,
   `type Order = { item: String, ... }`, is lighter: the runtime doesn't
   check it, and `olang check` reads it wherever a field is used.
2. Annotate the functions a file `share`s. A wrong value travels
   furthest from there, and one annotation covers every caller.
3. Annotate the private functions, then the empty lists and maps.
4. Run `olang check` after each file, and in CI. It is a parse and one
   pass per file.
5. Put `strict = true` under `[check]` in `olang.toml` to have `olang
   check` list the functions still without types. When none are left,
   `promote = ["untyped"]` keeps it that way.

Expect the first run after each step to stop on something. A parameter
you were sure was a `Float` turns out to get an `Int` from one caller,
or a function you thought returned a `String` returns `()` on one path.
Fix the caller, or say what is true with a union (`Int | Float`,
`String | ()`).

A few places need thought. An `http.serve` handler is
`fn handle(req: HttpRequest) -> HttpResponse`. A parsed JSON value is a
map, so `Map` is right until the function that turns it into one of your
structs, and the real types begin there. A function that takes handles uses their type names (`Channel`,
`Cell`, `Bytes`, `Frame`; `typeof` tells you the name). And a function
that returns another function says so: `fn adder(n: Int) -> (Int) -> Int`.

## What is not checked

- **Deep runtime container checks.** The runtime does not walk a
  container at a boundary; element types are the checker's.
- **Generic type parameters**: erased at runtime, `Unknown` to the
  checker. Their trait bounds are enforced separately.
- **Signature types inside function annotations.** The runtime checks
  callability and arity; a provable mismatch between `(Int) -> Int` and
  a lambda's own annotations (`(s: String) => ...`) is the checker's
  finding, labeled a promise-break.
- **Result payloads check one level.** The runtime verifies the present
  side's *base* type; structure inside the payload (list elements, a
  nested Result's own payload) is the checker's territory, like every
  other deep promise.
- **Intersections**: `A & B` annotations are not accepted. Writing one is
  a parse error.
- **The checker never speculates.** No inference across module
  boundaries, no narrowing from `if typeof(x) == ...`, no guesses about
  dynamic code. Anything short of proof is silence.

---

Next: [the language reference](language.md#type-annotations) for the
full annotation grammar, [Tooling](tooling.md#olang-check) for the
`olang check` command, or [Editors](editors.md) for the same
diagnostics in your editor.
