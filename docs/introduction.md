# Introduction

olang is a general-purpose programming language with a large standard
library. This chapter explains what the language is like, what it does
that others don't, and how the rest of the book is laid out. You don't
need to know olang already. Some programming experience helps, but the
first sections assume very little.

Part of [the olang book](README.md).

## What olang is

Here is a small olang program. It takes five daily temperatures, counts
the warm days and works out the average:

```olang
let temps = [21.5, 19.0, 23.5, 24.0, 18.5]
let warm = temps |> filter((t) => t > 20.0)

println(`${len(warm)} of ${len(temps)} days were warm`)
println(`average ${average(temps)}`)
```

```text
3 of 5 days were warm
average 21.3
```

The `|>` is a pipe. It hands the list on its left to the step on its
right, so a longer calculation reads from top to bottom as a series of
small steps. Values never change once they are made: filtering `temps`
gives you a new list and leaves the old one alone. Functions are values
you can pass around, like numbers or strings.

olang is what programmers call a functional language. It has pattern
matching, which takes data apart by its shape, record and enum types, and
errors that are returned as ordinary values.

Functions say what they take and what they give back:

```olang
fn warm_days(temps: [Float], above: Float) -> Int =
    temps |> filter((t) => t > above) |> len

println(warm_days([21.5, 19.0, 23.5, 24.0, 18.5], 20.0))   // 3
```

olang holds you to those types. Pass `warm_days` a string and `olang
check` tells you before the program runs; if the mistake is one it can't
prove, the call itself stops with an error that names the parameter. In
1.2 the annotations are optional, and a function without them accepts
anything. This book writes them on every function all the same, because
they document the code, catch mistakes early and let the compiler produce
faster code. A later release is planned to require them. [Types](types.md)
has the details.

A lot comes in the box. Besides text, lists and files, the standard
library has an HTTP client and server, SQLite built in, a PostgreSQL
client, data tables with statistics and machine learning, charts, a
toolkit for terminal programs, desktop windows, and a runtime that runs
olang in a web browser.

## Why you might want it

olang puts most of its effort into what happens after a program is
written: finding out why it failed, knowing what it can touch, and making
it fast without rewriting it.

### Any run can be replayed

Programs that touch the outside world are hard to debug, because the
outside world changes. A random number, the time of day, a file someone
edited or a slow network reply can each make a bug appear once and never
again.

The part of olang that deals with this is called the Open Timeline.
`olang record` runs your program normally and writes everything it
received from outside (random draws, clock readings, file contents,
network replies, database answers) to a trace file ending in `.olt`.
`olang replay` runs the program again from that trace. An olang program
is otherwise predictable, so the replay is exact. Here is a program that
rolls three dice:

```olang no-run
let rolls = [random.randint(1, 6), random.randint(1, 6), random.randint(1, 6)]
println(`rolled ${rolls}, total ${sum(rolls)}`)
```

Run it twice and you get two different rolls. Record it once, delete
the program, and replay the trace:

```text
$ olang record dice.ol
olang record: writing trace to dice.olt
rolled [5, 2, 6], total 13
olang: recorded 3 event(s) to dice.olt
$ rm dice.ol
$ olang replay dice.olt
rolled [5, 2, 6], total 13
olang replay: clean — 3 recorded event(s) reproduced
```

The trace carries the program's source inside it, so it replays next
month, on another Mac, with the original file gone. A replay is
guaranteed exact on macOS, by the same olang version that made the
recording. A later olang still reads the trace, and if anything about the
run has changed it stops at the first difference and says so.

A run that crashes is recorded too, so a colleague can send you the trace
of a failure and you can watch it fail as many times as you need. [Record
and replay](tooling.md#olang-record-and-olang-replay-the-open-timeline)
has the details.

### Races can be found on purpose

Some bugs depend on timing: two requests arrive together, a reply is lost
after the server has acted on it, the power goes between a write and a
sync. `olang sim` runs your program, or several programs talking over a
network, in a simulated world where a number called the seed decides the
order of events. You can try thousands of seeds in seconds, and a seed
that fails will fail the same way every time you run it. [Simulating
whole systems](sim.md) finds and fixes three such bugs step by step.

### Programs ask permission

Most languages let any line of code, including code in a library you
downloaded, read your files or talk to the network. olang lets a project
say what it is allowed to do. These permissions are called capabilities,
and they live in the project's `olang.toml`:

```toml
[capabilities]
fs = "read"     # may read files, but not write them
net = false     # no network
proc = false    # may not start other programs
```

A call that isn't allowed stops the program with a message that names
what was refused and why. You can tighten things further from the command
line with `--deny`, and you can give a single library less than the rest
of the program, so a small text-formatting dependency stays off the
network even if a future version of it tries.

You don't have to work the grant out by hand. `olang --trace-caps` runs a
program, watches what it used, and prints the tightest `[capabilities]`
block that would have been enough. Code can also ask what it was granted
and choose a different path:

```olang
let plan = if caps.allowed("net") => "fetch fresh prices" else => "use the cached prices"
println(plan)
```

Run normally, that prints `fetch fresh prices`. Run with `olang --deny
net`, it prints `use the cached prices`. Capabilities are still marked
experimental, so details may shift in a minor release. See
[Capabilities](packages.md#capabilities).

### It gets faster while it runs

`olang` has three engines, which the book calls tiers. Everything starts
on an interpreter, which walks through the program directly and is the
reference for what any program means. Functions that run often move to a
bytecode virtual machine, which runs a compact form of the code. The
busiest numeric code is compiled to machine code by a JIT (a
"just-in-time" compiler, which compiles while the program runs).

A faster tier either produces exactly the interpreter's result or
declines and hands the work back. There is nothing to configure, and no
fast mode that behaves slightly differently. [Writing fast
olang](performance.md) shows the program shapes that reach the fast
tiers, and [The execution model](ovm.md) explains the machinery.

### It compiles to machine code

New in 1.2.0, `olang build --native` compiles a program ahead of time.
You get one executable that starts at once and runs on a machine that has
never heard of olang:

```text
$ olang build --native primes.ol -o primes
built primes
$ ./primes
9592
```

Functions whose types the compiler can work out become plain machine
code, and the rest use olang's own runtime, linked in. Both give the
results `olang run` gives. `olang check --native` lists which functions
are which, with the line and the reason for each one that isn't fast.
Native builds are experimental, and are for Macs with Apple silicon and
Linux x86-64 with glibc. See [Compiling to machine code](native.md).

### A built program shows its work

`olang build` without `--native` packs a program into a single executable
together with its complete source code, its `olang.toml` and lockfile,
and its capability grant, with a checksum over all of them. `olang
inspect` reads these back and verifies them, so you can see what a binary
contains and what it is allowed to do before you run it. See [The
transparent binary](packages.md#the-transparent-binary).

## What else comes with it

Because values never change, olang can spread work across all your
processor's cores safely. `spawn` runs a function on its own thread,
`par_map` is a `map` that uses every core, and channels pass messages
between threads. There is no global lock like Python's. A closure (a
function that remembers values from where it was made) takes a copy of
what it uses, so two threads can't change each other's data. See
[Concurrency](language.md#concurrency).

The data stack does the work you might otherwise do with pandas or R.
`ods` has typed columns and data tables (frames), `stats` covers
statistical tests and time series, `learn` and `ml` do machine learning
with model formulas, and `plot` and `gg` draw charts. All of it is native
code underneath. See [The data stack](ods.md).

Databases are part of the standard library. `db` is SQLite, inside olang
itself, and `pg` is a PostgreSQL client with a connection pool. The two
are called the same way. See [`db`](stdlib.md#db-sqlite) and
[`pg`](stdlib.md#pg-postgresql).

When olang isn't enough, a project can add modules written in Rust or
Zig. They are built into the project's own olang and called like any
other module. See [Extensions](extensions.md).

Programs are data, too. `meta.parse` turns olang source into ordinary
olang values, so linters and code rewriters can be written in olang
itself. See [`meta`](stdlib.md#meta-the-program-as-data-the-open-ast).

There is one toolchain. The `olang` command runs, tests, formats, checks,
profiles, builds and documents programs, and is the language server your
editor talks to. Its companion `otc` creates projects from eleven
starters and manages their dependencies, including a personal shelf of
libraries you can use by name from any project. See [Command-line
tooling](tooling.md) and [Packages and dependencies](packages.md).

And the same language runs in the browser as WebAssembly, where an olang
program can drive the page ([olang in the browser](wasm.md)). The [web
SDK](web-sdk.md) builds on that to write a whole web application, server
and browser, in olang.

## Platforms and stability

olang is built, tested and supported on macOS. The installer also runs on
Linux and Windows, where olang is an unsupported preview: Linux binaries
are released and pass almost all of the test suite, and the Windows build
hasn't been verified on real machines yet.

The language and most of the standard library are stable, which means a
documented program keeps working through every 1.x release. The newest
parts are marked experimental. [Stability and compatibility](stability.md)
lists which is which, and is the official statement of the
[platforms](stability.md#platforms) covered.

There are few third-party packages so far, so most programs use the
standard library alone.

## How to read this book

If you are new, go on to [Installation](installation.md) and then [A
tour of olang](tour.md), which teaches the language by building one
small program from start to finish. After that, [Common
pitfalls](pitfalls.md) lists the things that tend to surprise
newcomers, and the [Language reference](language.md) is there for when
you want the precise rules. The [book's contents](README.md) list every
chapter and suggest routes through them for other goals, such as data
analysis or web apps.
