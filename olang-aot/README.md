# olang-aot

olang's ahead-of-time compiler: an olang program in, a native executable
out. [DESIGN.md](DESIGN.md) has the design in full and what was measured.

    cargo run -p olang-aot -- build prog.ol -o prog     # native binary
    cargo run -p olang-aot -- check prog.ol             # compiles natively? if not, why
    cargo run -p olang-aot -- c prog.ol                 # the generated C
    cargo run -p olang-aot -- capabilities prog.ol      # what it can reach: network, files, ...

`build` also writes that list beside the binary, as
`prog.capabilities.json`. It takes `--emit-c` (keep `prog.c` beside the binary), `-O0`..`-O3`,
`-Os` or `-Oz` (default `-O2`) and `--native-cpu` (`-march=native`). The C compiler is
`$CC`, else `cc`; on macOS that is clang.

A program that needs olang's own runtime (a boxed one; `check` says which)
allocates with jemalloc on Linux. `OLANG_AOT_JEMALLOC=0` set for the build
keeps the system's allocator, for comparing the two. DESIGN.md ("The
allocator of boxed binaries") has the numbers and what is left to try on
macOS.

## How it works

1. **Parse** with olang's own parser, so the language is exactly olang's.
2. **Lower** (`lower.rs`) to the compiler's program form: names resolved,
   builtins recognized, `x = col.set(x, i, v)` / `x[i] = v` made explicit
   writes. Anything not compiled yet is refused with its line and a plain
   reason. Refusing is the rule: an accepted program means what it means
   under `olang run`.
3. **Infer** (`infer.rs`) a static kind for every value, whole program, from
   the top level down. Each call with known argument kinds makes (or reuses)
   an instance of the callee specialized to them, and return kinds flow back
   to callers until nothing changes. This is the JIT's kind inference done
   ahead of time: the JIT seeds it from the arguments it sees at run time;
   here the program's own literals seed it.
4. **Generate C** (`cgen.rs`), one translation unit with the runtime
   (`rt/olang_rt.h`) pasted in, and hand it to the C compiler.

Values are unboxed: Int is `int64_t`, Float `double`, Bool `bool`; String
and List are reference-counted pointers with copy-on-write, which is how
olang's value semantics stay cheap (`xs = col.set(xs, i, v)` writes in place
when `xs` is the only owner). Parameters are borrowed, so calls cost no
count traffic.

## Why C as the backend

A native binary needs a linker, so a C toolchain is needed whatever the
backend; on macOS that toolchain is clang, which is LLVM. Emitting C gets
LLVM's whole optimizer with no LLVM dependency in olang's build, nothing to
keep in step with LLVM releases, and readable output (`olang-aot c`).
Cranelift's object backend remains an option for quick debug builds; its
code quality is what the JIT already gives.

## Rebuilds

A large boxed program is built in units whose objects are kept in the build
cache (`~/.cache/olang-aot`, `~/Library/Caches/olang-aot` on macOS), so an
edit compiles only the units it changed. On Linux a build with nothing to
link does not link: the cache keeps, for each output, the link's command and
the size and times of every file the linker read, and of the binary and
debug file it wrote. If any of them differs, the program is linked again.

- `OLANG_AOT_LINKER`: `lld`, `mold`, `gold`, `bfd`, or `cc` for the C
  compiler's own. Without it, boxed programs on Linux link with lld when it
  is installed or a Rust toolchain has it (`rustup`'s do), else with mold,
  else with the C compiler's own. If that linker fails, the build says so
  and uses the C compiler's own.
- `OLANG_AOT_CACHE=0` turns the cache off, `OLANG_AOT_CACHE_DIR` moves it and
  `OLANG_AOT_CACHE_MB` bounds it (2048).
- The cache also keeps the C of each module of a large program. An edit
  makes the C of the modules it changes, and of those whose C depends on what
  changed in them. `OLANG_AOT_KEEP=0` makes all of it every time, and
  `OLANG_AOT_KEEP=check` makes all of it and stops at a kept module that
  differs.
- `OLANG_AOT_TIMES=1` prints how long each phase of a build took, and of how
  many modules it made the C.

## A release of a project with extensions

A project with Rust `[extensions]` gets a runtime of its own, which cargo
builds in its `.olang` folder. `OLANG_AOT_PROJECT_PROFILE=size` builds that
runtime for a release: optimized over all crates at once, with most of them
compiled for size. The program is smaller and olang code runs faster, but
the runtime takes many minutes to build. The default is `quick`, for every
day. Each has its own build, so changing between them rebuilds neither.

## olang's semantics, kept

- Int arithmetic is checked: overflow, division by zero and `MIN / -1`
  raise olang's errors.
- A Float is always finite. The check is not made at every operation: a
  non-finite result of `+ - *` stays non-finite through more `+ - *`, so one
  check of the value a tree hands on catches it. A Float local stored from
  such a tree stays unchecked until it is used some other way, and a value
  computed from it carries its check. Before anything that could fail or be
  seen (a print, a call, a list write, a comparison, an index out of
  range, a division by zero) and before its block ends, a pending value is
  checked. When a check fails, the pending values and then the expression
  are recomputed in program order with each operation checked, so the
  error names the operation and line olang names.
- A loop that calls nothing and prints nothing, and only adds to Floats or
  updates list elements from their own values, puts its checks off further
  (`cgen/regions.rs`). It is written twice. The first copy runs up to 4096
  iterations at a time with no check on what stays non-finite by itself,
  then looks at the places such a value must have ended up in. If one is
  there, or an index or an Int operation would have failed, it puts back
  the variables and lists those iterations wrote and the second copy, the
  checked loop, runs from there and fails where olang does.
- Indexes are bounds checked; Int and Float compare exactly.
- A check is left out only where it cannot fail. A counted loop that
  indexes lists by its variable is written twice: one copy, without those
  bounds checks, runs when a test before the loop shows every such index
  is in bounds; the checked copy runs otherwise and fails where olang
  does. `+ - *` on Ints goes unchecked when the operands' ranges (from
  literals, loop variables and `len`) keep the result inside Int.
- Call depth is limited to the VM's 100000, with its message.
- Errors print `Error: Runtime error: <olang's message>` and `at FILE:LINE`,
  exit status 1, after flushing what the program printed. Using `()` where
  a value is needed (an absent map key plus one) prints olang's `Type
  error:` with its message.

## What compiles today

Top-level code and functions; `let`, `let mut`, assignment; Int, Float,
Bool, String, List (nested too); arithmetic, comparison, `&&`/`||`/`!`;
`if` (as a value too), `while`, `loop`, `for` over a range or a list,
`break`, `continue`, `return`; recursion and mutual recursion; literal
default arguments; `|>`; template strings; `xs[i]`, `xs[i] = v`, `col.set`,
`col.filled`, `xs + ys`, `map(a..b, (i) => ...)`; `println`, `print`,
`to_string`, `to_int`, `to_float`, `len`, `abs`, `min`, `max`,
`math.sqrt/round/floor/ceil/trunc/sin/cos`, `time.monotonic_ms`;
the rest of `math` (its Float functions with olang's domain errors, a
result that is not finite raising, `math.pow` of two Ints as an Int,
`gcd`, `lcm`, `factorial`, `sign`, the Int operations such as
`wrapping_add` and `rotl`, and the constants `math.PI` and the rest);
`typeof`, `clamp`, `unwrap_or`, `skip`, `concat`, `head`, `tail`,
`col.unique` (of Ints, Bools or Strings), `map_merge` and
`str.last_index_of`; `unwrap`, `is_ok`, `is_err`; `assert_eq`,
`assert_ne`, `assert`, `assert_true`, `assert_false`; `str.pad_start`,
`str.pad_end`, `str.fixed`, `str.lines`; `println` of several values;
annotations `Int`, `Float`, `Bool`, `String`, `List`, `Map` (checked at
compile time).

Maps: `#{ k: v }` literals (String, Int or Bool keys; an Int or Bool key
is its text, as in olang), `m.k`, `m[k]`, `map_get`, `map_get_or`,
`map_has_key`, `map_set`, `map_remove`, `map_len`, `map_keys`,
`map_values`, `#{ ...m, "k": v }`, `for (k, v) in entries(m)`, `==`,
printing. Keys stay in the order they were first set and removal closes
the gap, as olang's do. One kind of value per map.

Records: `{ x: 1, y: 2.5 }` literals, field reads (a field the record
lacks is `()`), `{ ...r, x: v }` updates, nesting, records in lists and
maps and as arguments and results, `==` (fields in any order), printing.
A record's shape is known at compile time, so a field is a slot at a
fixed position.

A value that may be `()` (what a map read gives) has its own kind: `??`,
`== ()`, printing and passing it around cost nothing extra; arithmetic,
comparison, `len`, indexing and `for` on it check, and raise olang's type
error when it is `()`. `if c => m[k] else => 0` is such a value too.

Writes are in place when the variable is the only owner, copied once
otherwise: `m = map_set(m, k, v)`, `m = map_remove(m, k)`,
`m = #{ ...m, "k": v }`, `r = { ...r, x: v }` (same fields). A freed
record goes to a free list by size, so a loop replacing records with
updated copies stops allocating.

`xs[i] = f(xs[i], ..)` hands the record to `f` when `f` only reads scalar
fields of it and updates it once (`{ ...p, x: v }`, same fields, outside a
loop): the update writes the record itself if nothing else holds it. A
map remembers its last String-key lookup, so a key read and then set is
hashed once. A list that only ever gets the literals 0 and 1 keeps a byte
per element; if the program uses such a list in a way the byte code does
not handle (printing it, a builtin over it), the whole program is compiled
with ordinary lists instead.

Lambdas and named functions are values: passed, returned, kept in lists
and called (`f(x)`, `adder(1)(2)`, `fs[0](x)`). Each lambda is a function
of its own whose first parameters are the locals it reads, captured by
value when the lambda is made, as olang captures them; a function value
is a record of those captures. Its kind names the function, so a call
through it is a direct call to the instance for its argument kinds.
`map(xs, f)`, `filter(xs, f)` and `fold(xs, init, f)` over a list are C
loops calling that instance. Refused for now: a lambda capturing a
`let mut` local (olang shares it with the lambda), a lambda reading the
`let` it is being bound to inside a function, `return` or `?` in a
lambda, one variable or result holding two different functions, and
printing or comparing functions.

Programs of several files: the entry and the project files its top-level
`use`s name (`use lib.geo`, `use lib.geo { area, scale as k }`, `use
lib.geo { * }`) compile as one typed program when all of them do. A file's
top-level code runs where it is first imported, once, as `olang run` loads
a module. An importer reaches what a file shares (`share fn`, `share let`)
by name or through the module's name (`geo.area`). An error in another
file is reported in that file, and its frames are named as olang names
them (`area (lib/geo.ol)`). Such a program is boxed for now when it has a
`use` of one of olang's own modules, `share use` or a `type` in an imported
file, a `use` after top-level code, or a cycle of imports.

Structs, enums, `match`, tuples, Results and `?`, and a variable that
holds two kinds compile typed too (DESIGN.md has the notes).

Not yet in typed code (refused with a reason, and the program goes to the
boxed back end): the stdlib beyond the list above, Float map keys, `map_*`
builtins on records, a record field read by a computed key, map/record
`==` against each other, a list, map or record field holding a scalar that
may be `()`, and `map_update` and the other `map_*` builtins that take a
function.

## Debugging

Every build has debug information in olang's terms. It goes to `OUT.debug`
(`OUT.dSYM` on macOS) beside the binary, where gdb, lldb, perf, Instruments
and `addr2line` find it; `--keep-symbols` keeps it in the binary and `-g0`
builds without it.

    gdb ./prog
    (gdb) break shapes.ol:12
    (gdb) run
    (gdb) bt
    (gdb) info locals

- Lines are the program's: `src/debug.rs` writes `#line` directives from
  the lines both generators note as they write C. A loop written twice has
  the same lines in both copies.
- A function `area` of `shapes.ol` is `area__shapes`; a lambda is
  `lambda__shapes`; a file's top level is `top_level__shapes` (`main` in a
  typed program); a top-level `let total` is `total__shapes`. A second one
  of the same name (a typed function compiled for other kinds) has a number:
  `area__shapes_2`.
- Locals and parameters have their own names. One that C has a use for
  (`int`), or that the function bound before, has a number: `int_2`,
  `total_2`.
- A typed program's values print as they are. In a boxed one a value is a
  word: `p ol_show(total)` prints it as olang would, in a running program. In
  a core dump an Int `n` is the odd number 2n + 1, so `p (long)total >> 1`.
- `next` stays in olang. `step` also enters the C helpers, which are in no
  olang file; `skip -gfi *<olang-aot>` makes gdb pass over most of them.
- In a core dump of a boxed program, olang's code is on the thread named
  `main`, which need not be the one gdb shows first: `thread apply all bt`.
- At `-O2` the C compiler may have dropped a local ("optimized out") and
  lines move about; build with `-O0` to step.
- `olang-aot c` prints the C without any of this; `build --emit-c` keeps
  what was compiled, with it.

What a full build costs and what the cache keeps is in DESIGN.md
("Debug information in olang's terms").

## Profiling

    olang-aot build --profile prog.ol -o prog
    ./prog                      # writes prog.profile.json as it ends

A program built with `--profile` samples itself a thousand times a second of
processor time, on each of its threads, and writes one JSON file when it
ends, or when Ctrl-C ends it. `OLANG_PROFILE_OUT=PATH` names another file.
The program prints nothing more than it did.

- The file is what `olang profile --format json` writes, and `jq -r .folded` gives the folded
  stacks other flame graph tools read.
- Each frame is an olang function with its file and line. A function the C
  compiler inlined has its own frame. `compiled` says `typed` or `boxed`;
  builtins and the runtime's work have the name of the builtin called.
- The names come from a table in the binary, so a stripped or moved binary
  still has them. `--profile` with `-g0` is refused: the table is made from
  the debug information.
- It works on Linux (x86_64) and macOS (arm64). On Linux a sample is of
  processor time, so a thread that waits has none.
- A child the program forks without starting another program is not sampled.

## Benchmarks

`olang-aot/bench/run.sh` builds and times the cross-language suite's
benchmarks the compiler takes (`benchmarks/xlang`) and two of its own in
`olang-aot/bench`: `particles` (4000 records updated 4000 times) and
`groupby` (2 million sales summed per region into a map of records).
Checksums agree with C++ and `olang run` on every row. Apple Silicon Mac,
Apple clang for both sides (`-O3`, `-ffp-contract=off`), median of 5
(`olang run`: 3), ms, built from olang 1.1.2 on 12 December 2026. These
are not olang 1.2.0 results:

| bench     | olang-aot | C++ | ratio | `olang run` |
|-----------|----------:|----:|------:|------------:|
| fib       |         5 |   3 |  1.7x |          12 |
| collatz   |        40 |  25 |  1.6x |          52 |
| nbody     |        85 |  39 |  2.2x |         637 |
| sieve     |        59 |   9 |  6.6x |         114 |
| matmul    |        20 |  17 |  1.2x |         176 |
| wordfreq  |       181 | 106 |  1.7x |         573 |
| kmeans    |        27 |  10 |  2.7x |         184 |
| particles |        62 |  12 |  5.2x |       5,390 |
| groupby   |        94 |  48 |  2.0x |         618 |

- **wordfreq, groupby**: each iteration builds its key string with two
  allocations (`"w" + to_string(n)`). When the table was made it also
  hashed the key up to three times (`map_has_key`, `map_get`, `map_set`);
  it now hashes once.
- **particles**: when the table was made, `ps[i] = step(ps[i])` built a
  new record per update. It now writes the record in place. The records
  are still separate blocks behind pointers, where C++ has them in one
  array.

The first table, also from olang 1.1.2 on 12 December 2026:
x86_64 Linux container, clang 18 for both sides, before maps and records:

| bench   | olang-aot | C++ (clang -O3) | ratio | `olang run` (JIT) |
|---------|----------:|----------------:|------:|------------------:|
| fib     |         8 |               5 |  1.6x |                13 |
| collatz |        60 |              37 |  1.6x |               100 |
| nbody   |       208 |              96 |  2.2x |            15,387 |
| sieve   |       201 |              48 |  4.2x |               737 |
| matmul  |        31 |              13 |  2.4x |               958 |

Where the remaining gap is:

- **nbody**: when these tables were made, the finite-Float checks: one
  for each arithmetic expression. The loop now puts them off to the end of
  a stretch of iterations (above) and runs within a few percent of the
  same C without the checks (129 ms against 129 on an x86_64 Linux desktop
  where it took 214 ms before).
- **sieve**: element size, when these tables were made. The list held
  8-byte Ints where C++ uses one byte per flag. A list of literal 0s and
  1s now holds bytes too; Bool lists do not yet.
- **fib, collatz**: checked Int arithmetic (overflow branches), which C++
  does not do.
- **matmul**: when the tables were made, the float check per accumulation
  and the bounds checks on `a[i][k]` and `b[k][j]`. The first now waits for
  the end of the sum; the others are proved away before the inner loop.

`olang run` on x86_64 is slow on nbody and matmul because of the OSR
return-value bug (open-lang/olang#13); on a Mac the JIT does better, the
compiled numbers should hold.
