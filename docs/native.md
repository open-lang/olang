# Compiling to machine code

`olang run` reads your program and runs it inside olang. `olang build
--native` compiles the program to machine code and gives you one
executable file. You can copy that file to another machine of the same
kind and run it there. It needs neither olang nor your source files.

The compiled program does what the program does under `olang run`: the
same output, the same errors with the same lines, the same exit status.
The few known differences are [listed below](#known-differences).

Native builds are Experimental: the options, the settings and the report
of `check` may still change in a minor release. They are for Macs with
Apple silicon and for Linux on x86-64 with glibc (most distributions; not
Alpine), and tested there.

Part of [the olang book](README.md) ·
[Command-line tooling](tooling.md) ·
[Packages and dependencies](packages.md#settings-for-native-builds)

## Table of contents

- [Installing what it needs](#installing-what-it-needs)
- [Building a program](#building-a-program)
- [How much faster it runs](#how-much-faster-it-runs)
- [Typed and boxed code](#typed-and-boxed-code)
- [Reading the check](#reading-the-check)
- [Getting a function typed](#getting-a-function-typed)
- [The same behavior as olang run](#the-same-behavior-as-olang-run)
- [Known differences](#known-differences)
- [What a program can reach](#what-a-program-can-reach)
- [Projects](#projects)

## Installing what it needs

A native build needs two things besides olang.

The native compiler is a separate download, because most people never
need it. This installs the one for the olang you use:

```bash
otc toolchain native
```

The other is a C compiler, which makes the machine code. On a Mac,
`xcode-select --install` installs one. On Linux it is in your
distribution's basic development package (`build-essential` on Debian and
Ubuntu, `base-devel` on Arch). A build that finds no working C compiler
says which command to run.

`otc doctor` checks both.

## Building a program

Save this as `primes.ol`:

```olang
fn count_primes(limit: Int) -> Int = {
    let mut count = 0
    for n in 2..limit {
        let mut is_prime = true
        let mut d = 2
        while d * d <= n && is_prime {
            if n % d == 0 => { is_prime = false }
            d = d + 1
        }
        if is_prime => { count = count + 1 }
    }
    count
}

println(count_primes(100000))
```

Build it and run the result:

```text
$ olang build --native primes.ol -o primes
built primes
$ ./primes
9592
```

Two more files appear beside `primes`. `primes.debug` (`primes.dSYM` on a
Mac) has the line numbers and names a debugger needs, and the program
runs without it. `primes.capabilities.json` says [what the program can
reach](#what-a-program-can-reach).

| Option | Effect |
|---|---|
| `-o OUT` | The name of the executable |
| `-O 0` to `-O 3` | How hard the C compiler optimizes. The default is 2. 0 builds fastest and runs slowest |
| `-O s`, `-O z` | Make a small program. `z` goes further than `s` and may run slower |
| `--dev` | Build with the project's settings for development, which is `-O 0` unless the project says otherwise |
| `-j N` | How many C compilers to run at once |
| `--profile` | The program samples itself as it runs, and writes where its time went to `OUT.profile.json` when it ends, as `olang profile --format json` does |

A program built on a Mac runs on macOS 11 and newer. Set
`MACOSX_DEPLOYMENT_TARGET` to ask for a later one. A C library the
program links, such as one from Homebrew, may need a newer macOS than
that.

The first build of a large program takes longest. Later builds compile
only what changed.

## How much faster it runs

The programs of the [cross-language suite](ovm.md#performance) and two
that work on records, under `olang run`, built with `olang build
--native` and its default `-O 2`, and written in C++ (`-O3`). Median
milliseconds with olang 1.2.0 on 23 December 2026, on an Apple M5 Pro:

| Program | `olang run` | Native | C++ |
|---|---:|---:|---:|
| fib(32), naive recursion | 11 | 6 | 3 |
| collatz, 1..300k | 48 | 39 | 24 |
| sieve to 10M | 106 | 33 | 10 |
| n-body, 2M steps | 643 | 64 | 39 |
| matmul 300×300 | 172 | 18 | 17 |
| string build, 2M appends | 138 | 37 | 14 |
| word frequency, 3M words | 560 | 161 | 106 |
| k-means, 200k points | 182 | 18 | 10 |
| 4,000 records updated 4,000 times | 5,277 | 23 | 12 |
| 2M sales summed by region | 616 | 85 | 48 |

On the first eight, the native program is 1.2 to 10 times faster than
`olang run` and takes 1.1 to 3.3 times as long as C++. Updating a record
in a loop gains the most, about 230 times. `-O 3` made no difference on
these programs.

These all compile to [typed code](#typed-and-boxed-code). Boxed code is
slower, and these figures say nothing about it.

## Typed and boxed code

The compiler has two ways to compile a function.

In **typed** code, the compiler knows what kind of value each variable
holds. An `Int` is a plain machine number, and adding two of them is one
instruction and a check for overflow. Loops over numbers gain the most
from this.

In **boxed** code, a value carries its kind with it and olang's own
runtime does the work, as it does under `olang run`. Everything olang has
can be compiled this way: maps from JSON, closures, the whole standard
library. It is slower than typed code.

You don't choose. The compiler uses typed code where it can and boxed
code for the rest, and one program can have both. The result is the same
either way; only the speed and the size differ. A program that is typed
throughout carries none of the runtime. One with boxed code carries the
parts of olang it may need:

| Program | Executable |
|---|---|
| `primes.ol`, all typed | 15 KB |
| `println(json.parse("1"))`, boxed | 40 MB |

(Linux on x86-64, 18 December 2026, without the `.debug` file.)

## Reading the check

`olang check --native` says whether a program compiles, and how, without
building it:

```text
$ olang check --native primes.ol
primes.ol compiles to machine code.

1 function in 1 file: 1 typed, 0 boxed
```

This one, `main.ol`, is mostly boxed:

```olang
fn total(prices: [Float]) -> Float = {
    let mut sum = 0.0
    for price in prices { sum = sum + price }
    sum
}

fn label(order: Map) -> String = order.name + ": " + to_string(total(order.prices))

match json.parse("{\"name\": \"tea\", \"prices\": [2.5, 4.0]}") {
    Ok(order) => println(label(order)),
    Err(e) => println("not an order: " + e)
}
```

```text
$ olang check --native main.ol
main.ol compiles to machine code.

2 functions in 1 file: 0 typed, 2 boxed
A typed function works on plain numbers, text and lists. A boxed one keeps every value as `olang run` does, and is slower.

main.ol: 0 typed, 2 boxed
  line 9: the whole file is boxed: `json.parse` is not in typed code yet
  boxed       1  total  line 9: the whole file is boxed: `json.parse` is not in typed code yet
  boxed       7  label  line 9: the whole file is boxed: `json.parse` is not in typed code yet
```

Each function has a line: typed or boxed, the line it starts on, its
name, and for a boxed one the line that made it so and the reason. Here
one line decided for the whole file.

A large program gets a summary: the commonest reasons, each with an
example, and the files with the most boxed functions. `--file PATH` lists
the functions of one file, `--all` those of every file, and
`--format json` gives the same as data.

A boxed function is not a fault. Most of a program spends little time in
any one function. Look at the functions that are slow
([Writing fast olang](performance.md) says how to find them) and leave
the others.

If a program can't be compiled, `check` names the line and the reason,
and so does the build.

## Getting a function typed

These are the rules for a function in a program that also has boxed code:

- Every parameter has a type, and it is `Int`, `Float`, `[Int]` or
  `[Float]`.
- The function is marked `share`, or a typed function calls it.
- Its file has only functions and `let`s, with no `use`.
- The function calls only functions of its own file and the builtins
  typed code has. `check` names one that it doesn't.

So the way to get a slow calculation typed is to give it a file of its
own. In the example above, `total` moves to `totals.ol`:

```olang
share fn total(prices: [Float]) -> Float = {
    let mut sum = 0.0
    for price in prices { sum = sum + price }
    sum
}
```

and `main.ol` starts with `use totals { total }`. Now the check says:

```text
$ olang check --native main.ol --file totals.ol
totals.ol: 1 typed, 0 boxed
  typed       1  total
```

`label` stays boxed, and calls the typed `total`.

## The same behavior as olang run

Whole numbers still stop the program when they overflow, an index out of
range is still an error, and an annotation is still checked. Take this
program, `share.ol`:

```olang no-run
fn share_of(total: Int, people: Int) -> Int = total / people

println("start")
println(share_of(10, 0))
```

Compiled, it prints what `olang run` prints, and exits with status 1:

```text
$ ./share
start

═══ Execution Error ═══
  × Runtime error: Division by zero
   ╭─[share.ol:4:1]
 3 │ println("start")
 4 │ println(share_of(10, 0))
   · ▲
   · ╰── error occurred here
   ╰────

  Call stack (outermost first):
    → share_of

ERROR: Error executing file: Execution failed
```

This is tested by running programs both ways and comparing what they
print, on both output streams, and their exit status. The programs are
the examples in this book, the ones in [`examples/`](../examples/), and
the programs in [`tests/compat/`](../tests/compat/), which every release
is checked against. When a compiled program does something
else, that is a bug in the compiler, unless it is listed here.

## Known differences

- In a few cases `runtime.last_error()` gives a call in its `frames`
  another line number, or none. The function names are right.
- A [trait bound](language.md#generics-and-trait-bounds) that isn't met is
  always reported as that. `olang run` can miss it inside a lambda, once
  the function has been called with a type that meets the bound, and then
  fails later with another message.
- Everything after the program's name is an argument for the program.
  Options of olang, such as those that record a run, have no effect on it.
- A program that starts `olang` itself, with `os.exec` for example, still
  needs olang on the machine it runs on.

## What a program can reach

The build writes down which kinds of outside things the program's code
can get at: the network, files, other programs and so on, with the lines
that do. For `primes.ol` every one is `"reachable": false`.

A project can set a limit. With `capabilities = ["time"]` in its settings
and a `fs.exists("a")` on line 9 of `main.ol`, the build stops:

```text
error: the program may reach time, and it can reach files_read too:
  files_read: main.ol:9 names `fs.exists`
```

`meta.eval`, modules loaded while the program runs, and extensions
can do anything, so a program that has them counts as reaching
everything.

## Projects

Give a folder instead of a file and its `main.ol` is built:
`olang build --native .`

The `[native]` section of `olang.toml` holds a project's settings: how
hard to optimize for development and for release, which machines it is
for, and the limit above. [Settings for native
builds](packages.md#settings-for-native-builds) has every key.

A project with [Rust or Zig extensions](extensions.md) also needs Rust's
`cargo` and olang's source code to build, with `OLANG_SOURCE` set to the
folder the source is in.
