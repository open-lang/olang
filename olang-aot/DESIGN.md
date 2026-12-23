# How olang-aot works

The design of olang's ahead-of-time compiler, what was tried and what was
measured. README.md says how to use it. The largest program it has compiled is a
desktop application written in olang, about 2,300 files with windows and
Rust extensions. Many of the numbers are from it, where it is called the
large application.

## Design, in short

Pipeline: olang's own parser, then `lower.rs` (names resolved, builtins
recognized, unsupported constructs refused with line and reason), then
`infer.rs` (whole-program static kinds; each function specialized per
argument-kind tuple; fixpoint from the top level, `Bot` for not-yet-known),
then `cgen.rs` (one C translation unit with `rt/olang_rt.h` pasted in),
then the system C compiler.

Backend decision: **emit C**. A native binary needs a linker, so a C
toolchain is required anyway, and on macOS that is clang, which is LLVM:
C gets LLVM's optimizer with no LLVM dependency in olang's build. Cranelift
object output stays an option for fast debug builds later.

Representation: Int `int64_t`, Float `double`, Bool `bool`; String and List
are counted pointers with copy-on-write (`xs = col.set(xs, i, v)` writes in
place when sole owner). Parameters are borrowed. A list a loop only indexes
(or writes as sole owner) has its buffer and length hoisted into locals.

Semantics kept, all tested against `olang run`: checked Int arithmetic,
Floats always finite (one check per arithmetic expression, and a Float
local's check deferred to where it is used or anything could fail; on
failure the pending values and the expression are recomputed op by op, in
program order, to name the failing operation and line), bounds
checks, the VM's 100000 call depth (passed as an argument, not a global),
olang's error messages plus `at FILE:LINE`, exit status 1.

The compiler does **not** share code with the JIT's kind inference: that
works on bytecode, is seeded by runtime argument kinds, and is
`pub(crate)`. Same lattice idea, separate implementation.

## Boxed back end (13 December 2026)

A program the typed back end refuses now compiles to the boxed back end
(`src/boxed.rs`), so untyped and stdlib-heavy code compiles instead of
being refused. `olang-aot check` says which back end took a file and, for
a boxed one, why the typed one did not.

- **Values.** A boxed value is one word (`olv`): odd for a small Int,
  2/4/6 for `()`, false, true, anything else an `Arc<olang::Value>`. The C
  side (`rt/olang_boxed.h`) has inline fast paths for Int arithmetic,
  comparisons and equality of scalars.
- **Runtime.** `olang-aot/runtime` (crate `olang-aot-runtime`, a
  staticlib) is a C ABI over olang's own `Value` and interpreter, linked
  into boxed binaries. Anything whose meaning is the interpreter's (a
  stdlib call, an operator on unusual kinds, a struct literal, a pattern,
  a method call, a map literal) is a *site*: a small expression,
  serialized at compile time, evaluated by an interpreter with its
  compiled operands bound as `__e0..`. Sites are deduplicated by shape.
  Each thread keeps a pool of interpreters, so a callback re-entering
  compiled code never shares one. These have no bytecode tier: what the
  compiler hands them is small and runs no olang function. Code that
  arrives at run time gets others, with the VM and the JIT as under
  `olang run`, made when the program first asks for such code
  (`with_tier`). A loaded module's scope and types live in the interpreter
  that loaded it, so those of other threads are copies of that one. Call
  depth is counted on across the border both ways, but the engine does not
  say how deep loaded code is when it calls back: those frames count as
  one.
- **Compiled in C:** control flow, `let`/assignment, the program's own
  function calls (defaults and named arguments resolved statically),
  lambdas and closures (captured by value, as the interpreter does),
  `match` (simple patterns inline, others through a site), `?`, `for`,
  modules: every `use`d file is compiled into the one C file, each module
  initialized once at its first `use`, as the run does. A compiled lambda
  passed to a stdlib function crosses as an olang function whose body
  indexes a native handle that calls back into C.
- **Errors** propagate as a 0 word with the error pending, so `attempt`
  and friends catch errors raised in compiled code. Uncaught: printed as
  `Error: <olang's error>` with the innermost file and line, exit 1.
- **Linking:** `olang-aot build` finds `libolang_aot_runtime.a` beside
  itself (or `$OLANG_AOT_RUNTIME`) and adds the system libraries in
  `src/rt/link_macos.txt` (`$OLANG_AOT_LINK` overrides). Build it with
  `cargo build -p olang-aot-runtime --release`.
- **Size** (18 December): boxed binaries link with `--gc-sections`
  (`-dead_strip` on macOS), and their symbols and debug information go
  to `OUT.debug` (`OUT.dSYM` on macOS) beside the binary, linked from it,
  so gdb and `addr2line -e OUT.debug` still name functions and lines
  (`--keep-symbols` keeps them in). A program that cannot reach `gui`,
  `toad`, `runtime`, `meta` or `fs.trash` (capabilities.rs) links the
  lean runtime, `libolang_aot_runtime_lean.a` beside the whole one (`cargo build -p
  olang-aot-runtime --release --no-default-features`: olang without
  gui/toad/audio/gamepad); `OLANG_AOT_LEAN=0` links the whole one.
  On Linux the link also leaves out each module of olang's the program
  cannot reach (`src/leave_out.rs`): `--defsym` points the module's entry
  function in the engine at `olr_left_out`, and the dead code removal
  drops what only it kept (HTTP and TLS, PostgreSQL, SQLite, `sim`,
  compression, plots and models, ...). The VM for olang code and its JIT
  go the same way: in a compiled program only a `sim` world (for a node
  that runs a program file) and code that arrives at run time
  (`meta.eval`, `runtime.load_module`) run there, so they stay when the
  program can reach one of those. A test names any entry the engine renamed. Apple's linker
  has no such flag, so a Mac binary keeps them.
  `OLANG_AOT_LEAN=0` turns this off too. Boxed hello on Linux: 242 MB
  before, 63 MB whole, 38 MB lean, 19 MB with the modules it cannot reach
  left out, 13 MB without the VM and the JIT.
- **Capability profile** (`src/capabilities.rs`): every build writes
  `OUT.capabilities.json` beside the binary: for the network, files (read
  and write), processes, the environment, databases, the clipboard,
  windows, devices (sound, microphone, controllers), time and randomness,
  whether the program can reach it and each line that does, with the
  function and the builtin. `olang-aot capabilities FILE` prints it
  without building. Functions are followed from the top level by name; a
  builtin counts where it is named, so one passed as a value or imported
  under another name is found, and a module used as a value counts as all
  of it. `any_code` lists what makes every capability reachable:
  `meta.eval`, `runtime.load_module`, a project's Rust extensions. It may
  list what never runs, and leaves out nothing the program can do through
  olang; a process it starts is not held to it. When the engine gains a
  builtin, the test `every_builtin_is_classified` fails until `effect`
  names what it does.
- **Refused for now:** `impl`/traits, decorators, `meta fn`, `par for`,
  a lambda with a default parameter, assigning a variable a closure
  captured, a nested `fn` that calls itself.
- **Not yet the same as `olang run`:** type annotations are not checked
  in boxed code; an error raised inside a compiled callback reaches the
  stdlib caller as a runtime error even when it was a type error.

The large application (13 December): `olang-aot check` passes 2,278 of its
2,293 files (the rest: files olang cannot parse alone, `use`s that do not
resolve under `olang run` either, one lambda with a default). It is 3.1M
lines of C (100 s at -O0, 2.8 GB). Its windows work natively: the program
runs on its own "main" thread so windows open, a project's Rust extensions
are linked in, and compiled functions with defaults can be called with
fewer arguments. Idle went from 125% CPU and 2.3 GB to 5 to 7% and 345 MB
(`olang run`: about 4% and 370 MB) by writing lists and maps in place when
unshared, matching Ok/Err/tuple/list/variant patterns in C, and calling
`chan`, `cell` and `str` builtins straight into their modules.
`OLANG_AOT_COUNT=1` prints the builtins that still go through the
interpreter.

The replay (13 December, evening) is that application run without a window
over 721 lines of recorded `olang test --format json`. It went from 30.7 s
natively to about 11.5 to 12 s; `olang run` takes 10.9 to 11.5 s. What did
it: unprefixed builtins called through `BuiltinFunctions::call_unprefixed`;
map/filter/fold over compiled lambdas without the interpreter; records,
string-keyed map literals, destructuring, defaults and float math in C;
`for i in a..b` counted in C; an item or field read only for one
comparison or sum borrowed in place (`olr_index_ref`, `olr_field_ref`);
`xs = xs + ys` growing in place (`olr_add_move`). What is left is mostly
the engine's own work (gui builtins, map_set, drops of large records),
which costs the same under both. clang -O1 took 10 minutes on the one C
file and gained nothing measurable, so its builds stay at -O0. Declared
parameter and return types are now checked in boxed code
(`olr_check_args`, `olr_check_ret`), aliases resolved as the interpreter
does; a failure is raised through the interpreter so the text matches.

Folds (14 December). Folding 24,000 items into a map with `map_set` took
seconds: the compiled `fold` kept its accumulator while lambdas borrowed
it, so every step copied the map. A lambda whose first parameter is
written once, as a call's first argument, now owns it (`owned_by_body`),
and `fold` hands the accumulator over to it (`OL_HAND0` in the call's
count, `AotFn.takes_first`): 8.9 s before, 0.38 s after (`olang run`:
0.40 s). Still quadratic natively: an accumulator used more than once
(`map_set(acc, k, (map_get(acc, k) ?? 0) + 1)`), `acc + [x]` and
`#{ ...acc }` in a fold's lambda.

Next for boxed code: annotation checks; trait impls; then speed, by
moving functions to the typed back end where inference can pin them (a
boxed caller of a typed function converts at the call), and fewer sites
on hot paths (field reads, templates, map literals).

### Debug information in olang's terms (18 December)

README's "Debugging" says how to use it; `src/debug.rs` is the whole of
it. While both generators write C they put a mark before each function and
each line of C. One pass at the end turns the marks into `#line`
directives and the generated names into olang's (a build), or drops them
(`olang-aot c`). A generator that writes a statement somewhere new (a
second copy of a loop) needs nothing more than to go through the same
`statement` function; lines of C without a mark belong to the line above.

- **The build cache.** A boxed statement's C always had its line number in
  it (`OL_AT`), so a line inserted in a module already changed the C of all
  the functions below it. What keeps rebuilds small is that the names hold
  no program-wide numbers, and that a unit is cut where the hash of a
  function's *name* says (`split.rs`), so moved or edited code stays in
  the unit it was in.
- **What it costs.** The large application at `-O0 -j 4` on an 18-core Linux
  machine, seconds (objects compiled), without this work and with it:

  | build | without | with |
  |---|---|---|
  | cold | 63.5 (180) | 68.7 (162) |
  | nothing changed | 24.0 | 24.6 |
  | an edit inside a line | 25.4 (2) | 26.7 (1) |
  | a line inserted | 25.6 (4) | 26.9 (2) |
  | a function added | 56.3 (133) | 26.9 (3) |

  `OUT.debug` is 231 MB instead of 183 MB, the binary 8 KB larger. So it is
  on by default. `-g0` gives back most of the cold build's 5 s, but its C
  has the numbered names, and a function added recompiles 73 objects.
- **Speed.** The ten programs of the bench gate have the same machine code
  at `-O2`, byte for byte, as without it.
- **Objects** are compiled from standard input, so they hold no temporary
  path. They do hold the source's whole path: two checkouts of a program
  share no objects.
- **macOS**, checked on 18 December (arm64, Apple clang 21, Xcode beta):
  - `tests/debug_info.rs` passes. At `-O2` clang leaves no code for a line
    that only binds a constant or names the result, so the test asks for
    fewer lines there.
  - `lldb ./prog` at `-O0`, typed and boxed: `b shapes.ol:3`, `bt`,
    `frame variable`, `next`, and `p (const char *)ol_show(x)` in a boxed
    program (`-dead_strip` keeps `ol_show`).
  - `OUT` and `OUT.dSYM` have the same UUID, and `codesign -v OUT` passes
    after the strip.
  - A crash (`kill -SEGV`): the report in `~/Library/Logs/DiagnosticReports`
    has olang functions, files and lines with the dSYM beside the binary. In
    a boxed program they are on the thread named `main`, which need not be
    the one that is marked as crashed.
  - `sample PID` names olang functions and lines. Instruments is not
    checked: `xctrace` could not record on that Mac ("Error connecting to
    DTServiceHub").
  - `C_WORDS` in `debug.rs` lacked macros of net/if.h and sys/resource.h. A
    unit test now asks the C compiler for the macros.

### The profiler (18 December)

README's "Profiling" says how to use it. `src/rt/profile.c` is the sampler,
one more object in the link of a `--profile` build. `src/profile.rs` makes the
table that turns addresses into olang functions. A build without the flag
has neither, and the same machine code as before.

- **Sampling on Linux.** Each thread has a timer on its own processor time
  (`timer_create`, SIGPROF to that thread). The link wraps `pthread_create`,
  so threads the runtime makes have one too. The handler follows the stack
  with `.eh_frame`, by a reader of its own, so nothing is compiled with
  frame pointers. It takes no lock and allocates nothing: the rules it has
  read are in a fixed table of atomics, the samples in a fixed ring.
- **Adding up.** A thread of the profiler's empties the ring every 10 ms. A
  typed program has one thread, and a second would make glibc lock in every
  `malloc`, so there the handler empties the ring itself.
- **Sampling on macOS.** A thread suspends each running thread every
  millisecond, reads its frame pointers with `mach_vm_read_overwrite`, and
  resumes it. A sample there is of the clock's time.
- **The table** is read from the debug information after the link: each
  range of addresses, with the functions inlined there. On Linux `objcopy`
  adds it as `.olang_profile`. macOS links twice, the second time with the
  table in `__OLPROF,__table`, and the build fails if the code moved.
- **Builtins.** The engine's own frames say nothing to a reader of olang.
  With the flag, `olang_boxed.h` leaves a note on the stack around each call
  into the engine, and the sampler reads which builtin it was.

What it costs on the same Linux machine, without and with the flag, in turns under the
bench lock. Other work was running, so the lowest is given:

  | program | runs | seconds | G instructions |
  |---|---|---|---|
  | the replay, `-O0` | 3 | 22.26, 21.41 | 115.8, 116.4 |
  | typed loop, `-O2` | 15 | 0.545, 0.522 | 2.100, 2.101 |
  | boxed loop of `max` and `min`, `-O2` | 15 | 2.87, 3.08 | 30.4, 30.6 |

The replay is measured by the clock, the loops in processor time. On the
first two the cost is below what the machine's noise hides (rounds of the
replay differ by more than 5%). The last is the worst case, 7%: every call is
a short one into the engine. Instructions are the program's own, without the
kernel's work for the signals. The replay's profile had 21,195 samples in
21.4 s and lost none. Its binary grew from 327 to 341 MB.

**macOS, to check** (nothing here has run on a Mac):

  1. `cargo test -p olang-aot --test profile`: typed, boxed, two threads, an
     inlined function.
  2. The build does not stop with "the linker moved the code". `otool -l OUT |
     grep -A4 __OLPROF` shows the section after the strip, and
     `codesign -v OUT` passes.
  3. `strip -S -x OUT`, sign it again (`codesign -s - -f OUT`), run it: the
     profile still has names.
  4. A small function that calls nothing (a leaf at `-O2`) is under its
     caller: this is the link register's part in `walk` and `add`.
  5. No frame is named from a wrong address in system libraries (arm64e
     signs return addresses; `PLAIN` takes the signature off).
  6. A program with many short tasks, and one that calls `os.exec` from
     several tasks at once, end with the output they have without the flag.
  7. Ctrl-C on a running program writes the profile and ends it by SIGINT
     (`echo $?` says 130).
  8. The replay built with and without `--profile` at `-O0`: the same
     answer, and the playing time less than 5% apart (the lower of two runs
     each). Suspending threads costs more there than a signal does on Linux.
  9. A program with a window open, built with `--profile`: it is usable and
     quits as usual.

### The allocator of boxed binaries (18 December)

On Linux a boxed binary allocates with jemalloc (5.4.0, the crate
`tikv-jemalloc-sys`, MIT or Apache-2.0); a typed one keeps the system's
allocator. `src/allocator.rs` is the whole of it. Building the runtime needs
a C compiler, `sh` and `make` for it, and no autoconf.

- The runtime archives hold jemalloc under names of its own
  (`_rjem_malloc`), which nothing calls. The link adds `src/rt/jemalloc.c`,
  which defines `malloc` and its family as jumps to them, so the engine, the
  C, a project's extensions, libc and plugins all have the one allocator.
  `--defsym` will not do: GNU ld leaves such a name out of the table other
  libraries look it up in, and libc goes on using its own malloc.
- `OLANG_AOT_JEMALLOC=0` when building keeps the system's allocator. It is a
  matter of the link only: no archive is built again. `jemalloc.c` is
  compiled through the object cache like the program's units, so a build
  with nothing changed still skips its link.
- A sanitized build has the sanitizer's malloc: `jemalloc.c` is empty under
  one. `tests/allocator.rs` holds it to that with a leak and an overflow.
  gcc says nothing in its macros of `-fsanitize=leak` alone: set
  `OLANG_AOT_JEMALLOC=0` for that.
- Its settings are read from `_RJEM_MALLOC_CONF`, not `MALLOC_CONF`.
- An extension that brings another version of `tikv-jemalloc-sys` does not
  build: cargo allows one crate to link jemalloc.

What it gives on Linux, the same program linked with and without it, in
turns under the bench lock (medians; 5 rounds of the replay, 7
of the others; other builds were running, so the change is the median of
the rounds' own):

  | program | G cycles | change | CPU s | peak MB |
  |---|---|---|---|---|
  | the replay | 98.3, 86.1 | -12% | 27.0, 21.9 | 346, 325 |
  | records | 10.85, 9.77 | -10% | 2.71, 2.44 | 15, 16 |
  | nested records | 11.24, 11.09 | -2% | 2.83, 2.71 | 71, 63 |
  | text | 6.98, 6.41 | -8% | 1.75, 1.59 | 12, 12 |

  The replay was faster in four rounds of five, and took 8% fewer
  instructions in all five. At its end it holds 326 MB instead of 348. A
  boxed hello starts in 2.6 ms instead of 2.35. A binary is 0.49 MB larger
  (hello 19.4 to 19.9 MB, the large application 323.4 to 323.9). jemalloc's settings are its
  defaults: nothing measured asked for others.

**macOS** keeps the system's allocator. jemalloc was tried there on 18
December (arm64, macOS 27.4). It works, but it is slower and holds more once
a program has settled. A library on macOS finds `malloc` in libSystem
whatever the binary defines, so jemalloc registers a malloc zone as the
binary starts and makes it the default. `OLANG_AOT_JEMALLOC=1` still links it.

  | | system | jemalloc |
  |---|---|---|
  | the replay, s (5 rounds in turns) | 8.32 to 8.47 | 8.71 to 8.80 |
  | the replay's G cycles | 37.3 to 37.8 | 38.9 to 39.1 |
  | the replay's peak RSS, MB | 344 to 350 | 326 to 334 |
  | the large application, peak footprint, MB (2 runs) | 639 | 528, 541 |
  | the same after 50 to 60 s, footprint, MB | 285, 288 | 345, 366 |

  What was checked with it linked:

  - `__rjem_je_zone_register` survives `-dead_strip`, and the signature is
    valid. The large application's binary is 0.32 MB
    larger.
  - The zone is in use: under lldb `malloc_zones[0]` is `jemalloc_zone`, and
    it owns the blocks `malloc` gives. `vmmap` does not list it.
  - The differential harness: 454 agree, 0 differ, 1 known.
  - Eight tasks starting 25 processes each, with `os.exec` and with
    `pty.spawn`, which forks: no hang and no wrong answer in three runs.
  - The large application opens its window and runs for 50 s.

  Not checked: menus, the clipboard, file dialogs and sound, which hand
  blocks between AppKit and the binary. Look at those first if it is ever
  turned on. `leaks` and `heap` cannot see into the zone, so leak checks need
  a build without it, and on macOS nothing turns it off by itself in a
  sanitized build.

### Rebuilding after an edit (18 December)

The large application, `-O0 -j 4` on the same Linux machine:

| build | before | now |
|---|---|---|
| nothing changed | 27.5 s | 3.6 s |
| a one-line edit | 28.7 s | 7.5 s |
| the edit undone (objects cached) | 26.5 s | 6.1 s |

The lower of two runs each, old and new compiler in turns, with cargo's look
at the project's runtime left out: it added about 0.6 s before and now runs
beside the front end.

What did it, largest first:

- The linker (`src/link.rs`). ld.bfd took 14 s, gold 7.7 s, lld 1.4 s.
  lld comes with the Rust toolchain. mold was not installed there, so
  that choice has never run.
- The front end on `-j` threads. Files are parsed ahead (`parse_ahead`),
  and each module's C is made by a generator of its own (`Gen::part`) and put
  together in the program's order (`Assembly`). The C is the same, byte for
  byte, at any `-j`. A constant several modules use is named by a hash of
  what it holds, so putting them together only drops repeated lines. Two
  keys with one hash make the whole program go through one generator.
- No link when nothing changed (`Record` in `src/link.rs`). The record is
  deleted before a link starts and written after the binary is in place, so
  a build stopped half way leaves none. The linker itself lists what it read
  (`--dependency-file`). A file written during the link is not trusted, and
  then there is no record.
- The debug split writes the stripped binary and `OUT.debug` side by
  side, and puts the checksum in the binary afterwards.
- Units of 256 KB, where they were 512 KB: an edit's C compiles in 1.4 s,
  from 2.0 s.
- Cargo's look at a project's runtime (0.6 s) runs while the C is made,
  once that runtime has been built before.

`tests/rebuilds.rs` holds the rules: edits, flags, another C compiler,
another runtime, damaged outputs, and builds killed at ten moments.

Then each module's C was kept between builds. Old and new compiler in turns
again, on a busier machine:

| build | before | now |
|---|---|---|
| nothing changed | 3.8 s | 2.3 s |
| a one-line edit | 7.7 s | 6.1 s |
| the edit undone (objects cached) | 6.3 s | 4.9 s |

How a kept module is known to be good (`src/boxed/kept.rs`, `view.rs`):

- A module's generator (`Gen`) cannot reach the loader. It holds a `View`,
  and each method of that is a question to the rest of the program, recorded
  with a digest of its answer. The next build asks the recorded questions
  again, in order, and uses the kept C when all the answers are the same.
- So state added to the loader or to `Shared` that the generator needs goes
  in `questions!` in `view.rs`. Without that the generator cannot read it.
- What is kept as a module's `Facts` (owned parameters, its typed code) must
  come from its own file alone. Whether the typed code is used depends on
  other files, and is decided on every build.
- The file is found by the compiler's own bytes, every `OLANG...` variable
  (but for three that change no C), and the module's number, path and tree.
  A tree made without macros is known by its source; one with macros is
  digested whole.
- `OLANG_AOT_KEEP=check` makes all of the C as well and stops at a kept
  module that differs. Run it after a change to the generator.
- Functions, globals and modules are numbered over the whole program, so a
  new function makes the C of the modules that use a later one: 313 of
  the large application's 507. Their settled C, and so their objects, stay the same.

What is left of an edit is about 1.1 s to parse and load, 0.9 s to settle,
cut and hash the C, 1.3 s of C, 1.6 s of linking and 1.1 s of splitting.
Parsing is the next thing to keep: 0.75 s goes to files that did not change.

lld's binaries are a little larger than ld.bfd's (boxed hello 20.1 MB
against 19.4 MB).

macOS, checked on 18 December:

- `tests/rebuilds.rs` passes there. The link runs with `ZERO_AR_DATE=1`:
  Apple's linker otherwise notes when each object was written, a cache hit
  sets that time, and the binary's UUID changed with it. The paths of the
  objects still count in the UUID.
- The C of a small boxed program is the same with `-j 2` and `-j 4`.
- The large application, which has extensions, builds and links with `-j 4`, and
  `codesign -v` passes. Rebuilding it there at
  `-O0 -j 4` takes 3.8 s with nothing changed (2.1 s of that splits off the
  debug information) and 4.1 to 4.2 s after a one-line edit.
- Every build links there: the record is only kept on Linux.

## Design: typed code inside boxed programs (13 December 2026)

Where the time goes in the replay (native, sampled): rendering about 60%,
of which the engine's `gui.*` layout is 26% and the flex passes of the UI
library, Loom, about 12%; building the lists a page draws from about 30%.

Fit with the typed back end:
- Loom's `lib/flex.ol` fits: 25 functions over Int and Float lists,
  `col.set`, loops and arithmetic, no imports, no records. It is the
  same shape as the benches the typed back end already runs at C speed.
- The page code does not: it builds lists of draw-op records of many
  shapes (`{ op: "rect", ... }`, `{ op: "text", ... }`), reads optional
  fields, and passes `Any`. The typed back end has no kind for "one of
  several shapes", so it would refuse these until it has a boxed kind.

Plan:
1. Typed islands. A module whose functions all lower in the typed
   pipeline for known parameter kinds is compiled typed, beside its
   boxed form. Each exported function gets a boundary: it checks the
   scalar kinds and the element kinds of list arguments, converts lists
   to typed buffers through a per-thread cache keyed by the list (the
   cache holds the list, so an address is never reused while cached),
   calls the typed code, and returns lists boxed, entering them in the
   cache so a list passed back in (`geo`) is not converted again. A
   failed check calls the boxed form, so behaviour never changes; a
   typed error is raised with the interpreter's message.
   Kinds come from parameter annotations. `flex.ol` has none, so this
   needs either annotations in Loom (`ints: [Int], floats: [Float]`, a
   change outside olang-aot) or a training run that records
   the kinds each function sees.
   Expected: the flex passes from about 12% to 1 or 2%.
2. Cheaper records in boxed code, for the page code: key strings
   made once per record literal (today every record allocates each key),
   maps built at their final size, and drops of records nothing else
   holds done without the engine's bounded-free queue where that is
   safe. `olr_record` and record drops are about a fifth of the time.
3. Later, the typed back end's boxed kind (milestone 1 below), so code
   like the page code compiles typed where kinds are known and boxed
   elsewhere within one function.

### Islands, as built (13 December 2026)

`src/island.rs` does the first step of the design above. A module whose
statements are only functions and `let`s (Loom's `lib/flex.ol`)
is lowered and inferred on its own, with a never-taken call seeded for
each exported function and each combination of its annotated kinds (`Int`,
`Float`, `Int | Float` split in two, `[Int]`, `[Float]`; at most 4 per
function). A combination that inference refuses is dropped and those
calls stay boxed. `cgen::emit_island` writes the module as its own C file
(`OL_ISLAND`: errors longjmp back instead of exiting, one mutex per
island) with an `oliN_K(const olv *args, olv *out)` entry per seed. The
boxed function offers its arguments to its entries before its own body.
Lists cross through `olr_typed_list` / `olr_from_typed_list` in the
runtime, cached per thread by the boxed list's Arc (48 entries), so a
list handed back from typed code and passed in again is not converted
twice. Set `OLANG_AOT_ISLANDS=0` to build without islands, and
`OLANG_AOT_VERBOSE=1` to see why a module stays boxed.

The replay: native 10.0 s against `olang run` 10.5 s. The flex passes now
take about 3% of it. What is left is building the page's lists (map_set,
spread, record building, closures through `olr_call`) and the engine's gui
builtins (18%, the same in both).

## The standard library in typed code (20 December 2026)

What still sends functions to the boxed back end was counted with
`olang-aot check --format json` over olang's 132 examples and benchmarks:
11 compiled wholly typed. Past the imports (92 functions, the next piece of
work below), the reason seen most was a standard library call typed code
did not know. So typed code now has:

- The whole `math` module. Its Float functions are the libm calls olang's
  module makes (Rust's `f64` methods call the same libm), with the module's
  domain checks before (`ln: input must be positive`) and its rule after: a
  result that is not finite raises `math.NAME: the result is not a finite
  number (...)`. `to_degrees` and `to_radians` multiply by the constant Rust
  uses, written in the C from `1f64.to_degrees()`, so the bits agree.
  `math.pow` of two Ints is Rust's `checked_pow`, then 0, 1 and -1 to any
  power. `gcd`, `lcm`, `factorial` and the Int operations take Ints only; a
  Float there is olang's error, which boxed code raises. The constants are
  Float literals.
- `typeof`: known at compile time for every kind but a `Dyn` (whose box
  names its kind, `ol_dyn_name`) and an `Opt`.
- `clamp` in the four combinations olang takes (`fmin(fmax(..))` for
  Floats, the same LLVM operations as Rust's `max` and `min`),
  `unwrap_or` (a result of either kind is a `Dyn`), `skip` (and `col.take`,
  `col.drop`), `concat` (generated as `+` of two lists), `head` and `tail`
  with their empty-list errors, `map_merge` of two maps, `col.unique` of
  Ints, Bools or Strings, and `str.last_index_of`.

Left out on purpose:

- `str.to_lower` and `str.to_upper`: Rust's are Unicode case mappings
  (Greek final sigma included), and a typed binary has no Rust in it.
  They need either the tables in C or a typed binary that may call into
  the runtime.
- `col.unique` of Floats: olang hashes 0.0 and -0.0 apart but `==` finds
  them equal, so its answer depends on the hash. Boxed code gives it.

ASan found that `[1] + [2.5]` in typed code (lists of two item kinds
added) released both operands twice; fixed, with a test.

## Typed programs of several files (20 December 2026)

A program whose top-level `use`s name project files now compiles typed
when every file it reaches does. `src/modules.rs` finds the files with
olang's own resolver (the same calls the boxed loader makes), depth first
from the entry, and refuses a `use` of one of olang's modules (`fs`,
`std.str`, an embedded package such as `prelude`), a file that does not
parse, and a cycle. Those programs stay boxed.

Lines. The files are one program to the rest of the compiler: each file's
lines are numbered on from the files before it (`Module::base`), so a
place (`report::place`) still is one number and says which file it is in.
`lower.rs` adds the base where it reads a statement's line. Nothing in
infer.rs or cgen.rs had to learn about files for errors to be placed.
Three places take a line apart again: the error report (`ol_report` reads
`ol_file_name` and `ol_file_base` and shows the file's own lines, the
entry as it was given and any other file by its whole path, as `olang
run` does), the debug information (`Debug::with_bases`: a `#line` names
the file a mark's line is in, which matters in `main`, where each file's
top-level code is inlined), and refusals (`Modules::in_file`).

Names. Each file has its own top-level names (`lower::Scope`): its
functions, its `let`s, what its `use`s bind and what it shares. A `use`
binds the module's name (`geo` for `use lib.geo`), then the names asked
for (`{ area, scale as k }`, `{ * }` or a bare `use` of a file for all it
shares). A later import of a name replaces an earlier one, as under
`olang run`. `geo.area` and `geo.scale` resolve to the shared function or
`let` when `geo` is no local. Function and global ids are the program's,
so inference and the C are unchanged; C names and frames carry the file
(`area__typed_geo`, `area (lib/geo.ol)`, `<lambda> (lib/geo.ol)` as
olang lists them).

Order. A file's top-level code runs where it is first imported, once,
depth first, as olang loads a module. Because a `use` after top-level code
would let a function reach a name before the import ran, that is refused.

Refused for now, all to the boxed back end: `type` declarations in an
imported file (olang's rules there are uneven: a struct literal works in
a file that never imported the type, a variant does not, and importing
the enum's name does not bring its variants), `share use` in an imported
file, a destructuring `share let`, a shared `let` bound twice, and an
import that would replace the file's own name (olang raises an error).

Measured with `olang-aot check` over olang's examples and benchmarks:
18 of 132 files compile wholly typed (11 before). The 7 new ones are
library files, which were refused before for their `share`. No entry
program that imports compiles wholly typed yet: of the 59 files with a
`use`, the most common first refusals are standard library calls typed
code does not make (`re.captures`, `fs.read_file`, `db.query`,
`col.count_by`, `str.pad_end`, `unwrap`, `is_ok` and others, 18), a
`type` in an imported file (16), a `use` of olang's own modules (15) and
macros the plain parser does not expand (3).

## Results, assertions and string formatting (21 December 2026)

Counting the calls typed code lacked across olang's examples put
`unwrap` first by far (289 calls in 65 files), then the assertions
(`assert_eq` and the rest, 18 files), `str.pad_start`/`str.pad_end`,
`str.lines`, `str.fixed` and `is_ok`/`is_err`. All of those compile typed
now, and so does `println` of several values (a space between them, as
olang prints them; `print` still takes one).

- `unwrap(r)` raises olang's `Unwrap failed on error: E`, with `E` shown
  as a list shows it (a String quoted). `is_ok` and `is_err` read the
  Result's shape.
- The assertions are nodes of olang's tree when their message is a
  literal or absent, and `lower.rs` writes each as its values kept in
  hidden locals and an `if` that raises (`Builtin::AssertFail`) with
  olang's words: `Assertion failed: A != B` (a String in Rust's debug
  form), `condition is false`, `expected true, got false`. `assert_eq`
  is taken where the typed `==` means what olang's assertion means: an
  Int and a Float at the top compare as numbers, and inside a list only
  values of one kind are compared (olang's `[1] == [1.0]` is false).
  An assertion written as a call with a computed message stays boxed.
- `str.pad_start`/`str.pad_end` count characters, cycle the pad's
  characters and raise olang's error past 2^28. `str.fixed` is C's
  `%.*f` (exact, as Rust's formatting is) with olang's two rules: no
  negative zero, and an Int with no decimals keeps its digits.
  `str.lines` splits as Rust's `str::lines` does (a `\r` only before a
  `\n`). The `keep_ends` option is refused.

Measured again over the 132 files: 20 compile wholly typed (18 before),
and 22 functions are typed inside boxed programs (12 before). What stops
the rest is now mostly I/O: of the first refusals, `fs.*`, `os.*`,
`db.*`, `json.*`, `http.*`, `time.sleep` and other modules of olang's
own account for most of the 62 refused calls, then a `type` in an
imported file (16) and a `use` of olang's own modules (15). The pure
calls left are few: `col.count_by` (2 files), `col.flat_map`,
`str.parse_float`, `entries` as a value.

## What is next for typed code

The I/O modules: a typed binary that can call the runtime for `fs`,
`os`, `json` and `db`, which is where most of what stays boxed now
stops. Then types declared in imported files, and the few pure calls
above.

## The finite-Float rule

"A Float is never inf or NaN" stays, with no switch to turn it off. Its
cost on nbody (Linux, gcc, 18 December, medians of 21 alternating
runs): 214 ms when every expression was checked, 129 ms now, 129 ms for
the same C with the finite checks taken out by hand. `src/cgen/regions.rs`
does it: a loop without calls or output runs up to 4096 iterations
unchecked, then the values that keep an overflow are looked at, and a
stretch that went wrong is undone and run again by the checked loop.
Not taken: loops with `break`, `return`, a call or a list built in them,
`for x in xs`, and `fold`.

## Build and test

    cargo build -p olang-aot --release
    cargo test -p olang-aot                  # unit tests + tests/programs
    cargo run -p olang-aot -- build FILE.ol -o out [--emit-c] [-O3] [--native-cpu]
    cargo run -p olang-aot -- check FILE.ol  # compiles natively? if not, why
    cargo run -p olang-aot -- c FILE.ol      # the generated C

On a small machine use `--profile fasttest` and a separate
`CARGO_TARGET_DIR` (cold build of the olang lib about 10 minutes).

Adding a test: put `NAME.ol` in `olang-aot/tests/programs/`, record
`NAME.out` with the real `olang run NAME.ol > NAME.out`, and for an
expected failure write olang's error message (the text after "Runtime
error: ") into `NAME.err`. Expected output always comes from olang
itself, never written by hand.

Memory check: `olang-aot c FILE.ol > x.c && gcc -O1 -fsanitize=address,undefined x.c -lm`
(where clang has no ASan runtime, gcc does).

Benchmarks: `olang-aot/bench/run.sh [bench...]` (needs the release build;
`OLANG_AOT` overrides its path). It runs `benchmarks/xlang/src/{fib,collatz,
nbody,sieve,matmul,wordfreq,kmeans}.ol` and `olang-aot/bench/{particles,
groupby}.ol` against the `.cpp` beside each (`clang++ -O3
-ffp-contract=off`) and `olang run`, and says whether the checksums agree.

A `.err` file whose text starts `Type error: ` is matched as written (the
error olang raises for `()` used as a value); any other is a runtime
error's message.

On macOS ASan works with Apple clang
(`cc -O1 -fsanitize=address,undefined`), and `leaks --atExit -- ./prog`
checks for leaks.
