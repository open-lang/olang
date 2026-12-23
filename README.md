<p align="center">
  <img src="branding/banner.svg" alt="olang" width="840">
</p>

# olang

olang is a general-purpose programming language with a large standard
library. You write a short program and run it straight away, and when it
grows you can compile it to machine code. olang can also record a run and
play it back exactly, and it lets you decide what each program is allowed
to touch on your computer.

Here is a complete program. It takes four sales, adds them up by region
and prints a table:

```olang
use ods { col }

let sales = ods.frame({
    region: ["east", "west", "east", "west"],
    amount: [25.5, 320.0, 80.0, 40.0],
})
let summary = sales
    .group_by("region")
    .agg({ revenue: col("amount").sum(), orders: ods.count() })
    .sort_by("revenue", descending: true)
println(summary)
```

```text
Frame[2 x 3]
┌────────┬─────────┬────────┐
│ region │ revenue │ orders │
│ String │   Float │    Int │
├────────┼─────────┼────────┤
│ west   │   360.0 │      2 │
│ east   │   105.5 │      2 │
└────────┴─────────┴────────┘
```

There was nothing to install first. Data tables, statistics, charts,
SQLite and PostgreSQL, a web server and a test runner all come with olang.

## A taste of the language

Values never change once made, functions are ordinary values, and data
usually flows through a pipeline of small steps. Pattern matching takes
data apart by its shape:

```olang
type Shape = enum { Circle(Float), Rect(Float, Float) }

fn area(s: Shape) -> Float = match s {
    Circle(r) => 3.14159 * r * r,
    Rect(w, h) => w * h
}

let total = [Circle(1.0), Rect(2.0, 3.0), Circle(0.5)]
    |> map(area)
    |> sum

println(`total area: ${str.fixed(total, 2)}`)   // total area: 9.93
```

The types on `area` are checked. `olang check` reports a mistake it can
prove before the program runs, and the running program checks the rest at
each call. The compiler uses the same types to decide which functions can
become plain machine code.

Because nothing is shared and changed in place, spreading work over every
core is a one-word edit: `map` becomes `par_map`.

## What makes it different

You can replay any run. A program that rolls dice gives a different
answer each time, and that is what makes a bug in it hard to chase.
`olang record` saves everything the run took in from the outside world
(the random numbers, the clock, files, network replies) into one trace
file. `olang replay` plays the run back as often as you like, even from a
folder where the program itself is gone:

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

A replay is guaranteed exact on macOS, by the same olang version that
made the recording.

You decide what a program may touch. A project's `olang.toml` can say
whether its code may read or write files, use the network, start other
programs or open databases. Anything not granted is refused when it is
tried, and that includes a library you pulled in. `olang --trace-caps`
watches a run and prints the smallest grant that would have been enough.

Programs get faster while they run. Every program starts on an
interpreter. Functions that run a lot move to a bytecode virtual machine,
and number-heavy ones are compiled to machine code. A faster engine gives
exactly the interpreter's answer or hands the work back, so there is no
mode to choose.

You can compile a program ahead of time. `olang build --native` turns it
into one executable that runs on a machine without olang, with the same
output and the same errors. `olang check --native` lists which functions
became fast typed code and why the others did not. This is new in 1.2.0
and still experimental:

```text
$ olang build --native primes.ol -o primes
built primes
$ ./primes
9592
```

You can test a whole system with a seed. `olang sim` runs a program, or
several programs talking over a network, in a simulated world that can
drop messages and crash machines. The same seed always gives the same
run, so a race found once can be replayed until it is understood.

The [introduction](docs/introduction.md) walks through each of these with
an example.

## Installation

The current release is olang 1.2.0. It is built, tested and supported
on macOS. The installer also runs on Linux and Windows, where olang is
an unsupported preview.

On a Mac (or Linux), open a terminal, paste this line and press Return:

```bash
curl -fsSL https://raw.githubusercontent.com/open-lang/olang/main/install.sh | sh
```

On a Linux without `curl` (a fresh Debian), use `wget -qO- https://raw.githubusercontent.com/open-lang/olang/main/install.sh | sh`.
On Windows, run `irm https://raw.githubusercontent.com/open-lang/olang/main/install.ps1 | iex` in PowerShell.
The installer picks the right download for your computer, checks the
release's signature and the download's checksum, and needs no Rust and
no administrator password. Then quit and reopen your terminal (or run `source ~/.zshrc`, or whichever
file the installer names) and run `olang --version`. With Homebrew,
`brew install ooyeku/olang/olang` works too.
[Installation](docs/installation.md) covers every other way to install,
the platforms olang runs on, and what to do when something goes wrong.
Once it is installed:

```bash
olang script.ol            # run a program; arguments reach os.args()
olang                      # start the REPL
olang test                 # run test blocks under the current directory
olang check                # report type errors without running anything
olang build --native app.ol -o app   # compile to machine code
otc new myapp              # start a project
```

Compiling to machine code needs one more download, `otc toolchain
native`, and a C compiler. It works on Macs with Apple silicon and on
Linux x86-64 with glibc. [Compiling to machine code](docs/native.md) has
the steps.

## Documentation

[The olang book](docs/README.md) is the documentation. If you are new,
read the [introduction](docs/introduction.md) and then
[A tour of olang](docs/tour.md), which builds one small program from
start to finish. After that:

| For | Read |
|---|---|
| the exact rules of the language | [Language reference](docs/language.md) |
| annotations and `olang check` | [Types](docs/types.md) |
| every built-in function | [Standard library](docs/stdlib.md) |
| tables, statistics, charts and models | [The data stack](docs/ods.md) |
| the `olang` command | [Command-line tooling](docs/tooling.md) |
| projects, dependencies and permissions | [Packages](docs/packages.md) |
| modules written in Rust or Zig | [Extensions](docs/extensions.md) |
| what will and won't change in 1.x | [Stability](docs/stability.md) |

The test suite runs every olang example in the book and in this file that
can run on its own, and checks the syntax of the rest. [The
changelog](CHANGELOG.md) lists what each release changed.

## Examples

The [`examples/`](examples/) folder holds complete programs you can read
and run: command-line tools, a template engine, a regular-expression
engine, a small Lisp written in olang, HTTP services, an issue tracker
whose front end is olang running in the browser, data analyses, and a
harbor simulator that runs for a long time
([`concurrency/demo/`](examples/concurrency/demo/)). To run them all,
`cd examples && olang run_all.ol`.

## License

MIT

<p align="center">
  <img src="branding/mascot.svg" alt="Ollie, the olang otter" width="180"><br>
  <sub>Ollie, the olang otter</sub>
</p>
