# olang examples

These are complete programs. Each does real work and prints what it
computed. Run any of them directly:

```bash
olang examples/language/metatool/main.ol
olang examples/tools/survey/main.ol summary src/
```

To run all of them, use the harness. It starts each program in its own
`olang` process, prints a pass/fail summary, and exits non-zero if any
of them failed:

```bash
cd examples && olang run_all.ol
```

Every named function in these programs declares the types of its
parameters and its result, so they are also examples of
[typed olang](../docs/types.md).

New to olang? Start with [`parser/`](language/parser/) or
[`loganalyzer/`](data-processing/loganalyzer/): both are short, and
split into modules the way a larger program would be. For one program
that uses nearly every part of the language, read
[`demo/`](concurrency/demo/). [The book](../docs/README.md) teaches one
feature at a time.

## Language

- [`parser/`](language/parser/) is a parser combinator library
  (`lib/combinators.ol`) with an arithmetic calculator built on it. A
  parser is a function from the input and a position to a result, and
  `seq`, `alt`, `many` and `chainl1` combine parsers into bigger ones.
- [`regex/`](language/regex/) is a backtracking regular expression
  engine. A recursive-descent parser turns the pattern into a tree, and
  a matcher walks the tree. It supports `. * + ? | ( )`, classes such
  as `[a-z]` and `[^0-9]`, the anchors `^` and `$`, and `\d \w \s`.
- [`minilisp/`](language/minilisp/) is a small Lisp. The reader builds
  `LVal` enum values, the evaluator walks them with maps as
  environments, and every error is an `Err`.
- [`template/`](language/template/) is a mustache-style template engine:
  a lexer, a parser and a renderer over a JSON context. It supports
  `{{ dotted.paths }}`, `{{#each}}`, `{{#if}}`, and `{{ . }}` for the
  current item.
- [`markdown/`](language/markdown/) converts markdown to HTML. One
  module splits the text into blocks and another renders the inline
  spans.
- [`jsonschema/`](language/jsonschema/) validates JSON documents against
  a JSON Schema and reports each error with its path, such as
  `$.address.zip`.
- [`workflow/`](language/workflow/) is a state machine engine whose
  transitions carry guards and actions as functions. An expense approval
  and a turnstile run on it, and each run prints its audit trail.
- [`metatool/`](language/metatool/) reads an olang program with
  [`meta.parse`](../docs/stdlib.md#meta-the-program-as-data-the-open-ast)
  and lists its imports and every bare `unwrap(...)`, grouped by the
  function it is in.
- [`macros/`](language/macros/) defines four macros: `@bake` computes a
  value while the program loads, `@unless` adds a control form, `@dbg`
  prints an expression with its value, and `@json` generates a
  serializer from a type. [The macros chapter](../docs/macros.md)
  explains how they work.
- [`derives/`](language/derives/) keeps its macros in a module and
  imports them. From one `type Contact` declaration, `@json`, `@builder`
  and `@arbitrary` generate a serializer, a builder and a set of tests
  that `olang test` finds.
- [`instrument/`](language/instrument/) is a macro library for watching
  a program: `@memo` caches a function, `@trace` logs its calls,
  `@timed` times an expression, and `@dbg` prints one. Run
  `olang expand main.ol` to read the code they add.
- [`contracts/`](language/contracts/) has `@require` and `@ensure`,
  which quote the condition that failed, and `@fmtc`, a format string
  whose placeholders are counted against its arguments while the program
  loads.
- [`packages/`](language/packages/) is a library package, `geometry`,
  and a program, `demo`, that depends on it by path. See
  [the packages chapter](../docs/packages.md).
- [`capabilities/`](language/capabilities/) runs one app twice against a
  dependency that tries to read a secret file. The guarded manifest
  gives that dependency `fs = false`, which stops it; the unguarded one
  lets it through.

## Data

[The data stack chapter](../docs/ods.md) teaches the frames and series
these programs use.

- [`loganalyzer/`](data-processing/loganalyzer/) parses application logs
  with `re` capture groups and counts them by level and route. It
  handles malformed lines and missing or empty files.
- [`dataproc/`](data-processing/dataproc/) reads a CSV into a frame,
  computes revenue by region, and writes a JSON report.
- [`meterflow/`](data-processing/meterflow/) streams meter readings from
  JSON lines in bounded memory, joins them to two CSV tables, prices
  them, caches the result in the columnar format and charts it.
- [`timeseries/`](data-processing/timeseries/) finds an incident in four
  weeks of daily latency with a 7-day moving average, day-over-day
  change, a running maximum and a rank.
- [`statlab/`](data-processing/statlab/) compares 10,000 simulated
  subjects with Welch's t-test, checks the answer with a permutation
  test and a bootstrap interval, and fits a regression to 5,000 rows.
- [`crunch/`](data-processing/crunch/) mixes deep recursion, `bigint`,
  parallel maps, frames and the bundled collections. Every stage is
  checked against an answer computed another way. `--heavy` makes it ten
  times bigger.
- [`climate/`](data-processing/climate/) downloads Our World in Data's
  CO2 and energy datasets (about 24 MB, cached) and writes a report
  with charts to `out/`: the global trajectory, the largest emitters,
  the countries whose GDP rose as their emissions fell, and a model of
  CO2 against energy use.
- [`crimes/`](data-processing/crimes/) downloads the City of Chicago's
  crime record, 8.6 million rows and about 2 GB, and analyses it: the
  long-term trend, arrest rates, the time of day, k-means clusters on
  the map, and a logistic regression that predicts arrests. The
  clustering and the regression are written in olang.

## Concurrency

- [`demo/`](concurrency/demo/) is Harborline, a simulated port. Vessels
  arrive from a seeded random stream, a scheduler assigns berths by
  depth and tide, threads unload them over channels, and tariffs come
  from pricing rules held as expression trees. Every movement goes into
  SQLite, and each day's digest is signed. The state is one record that
  `tick()` maps to the next, and the invariants are checked every
  simulated day. `olang main.ol --ticks 48 --fast` runs two days.
- [`scheduler/`](concurrency/scheduler/) starts four fetches with
  `spawn`, joins them, then runs them again with a time limit through
  `task.join_timeout`.
- [`parmap/`](concurrency/parmap/) counts primes one block at a time,
  then with `par_map`, then with `par for`. It checks that the answers
  agree and prints the speedup.
- [`pargrep/`](concurrency/pargrep/) searches a directory with one
  worker thread per chunk of files, and compares the time with a
  sequential search.
- [`nbody/`](concurrency/nbody/) simulates gravity between 200 bodies.
  Its inner loop reads struct fields and calls `math.sqrt`, the kind of
  code the JIT compiles well. A test checks that momentum is conserved.

## Tools

- [`survey/`](tools/survey/) reports the files and lines in a directory
  by language. Its commands and flags are one `cli` spec, and `term`
  draws the tables and the progress bar. `olang build` turns it into one
  executable.
- [`taskcli/`](tools/taskcli/) is a task tracker that keeps its tasks in
  SQLite.
- [`oshell/`](tools/oshell/) is a shell: pipelines, redirection,
  globbing, `$VAR` and `~`, quoting, `;`, `&&` and `||`, 27 builtins,
  aliases, and a history kept across sessions.
- [`watch/`](tools/watch/) runs a command or a pipeline again and again
  until Ctrl-C, then prints a summary.
- [`metro/`](tools/metro/) plans trips in a fictional city with the
  bundled collections: a graph for the fastest routes, a heap for the
  departure board, and a union-find for what stays connected when a line
  closes.

## Web

- [`app/`](web/app/) is an issue tracker: SQLite with migrations, a JSON
  API with validation, comments, an audit trail and CSV export, and a
  frontend written in olang that runs in the browser as WebAssembly.
  [The browser chapter](../docs/wasm.md) works through it. It also
  serves small pages for the canvas, charts and web workers.
- [`ledger/`](web/ledger/) is a personal finance app. The server stores
  money as integer cents and returns plain rows; the browser half
  computes the totals and draws the charts with `ods` and `viz`.
  `seed.ol` fills it with demo data.
- [`webserver/`](web/webserver/) is a small notes API: a router with
  `:id` parameters over an SQLite table.
- [`loadtest/`](web/loadtest/) starts a server and a fleet of clients in
  one process, prints the latency and throughput, and checks that the
  server recorded every request the clients made.

`app/`, `ledger/` and `webserver/` run until you stop them, so the
harness skips them and says so. Integration tests under `tests/` start
each of them and call their APIs.

## Windows and terminals

These need a display or a terminal, so the harness leaves them out.

- [`gui/window.ol`](gui/window.ol) opens a window with a text field, a
  button and a list, drawn with olang's own window engine.
- [`gui/menubar.ol`](gui/menubar.ol) puts a live readout in the macOS
  menu bar, with a panel and a notification.
- [`tty/echo.ol`](tty/echo.ol) prints every key event the terminal
  sends, and [`tty/size.ol`](tty/size.ol) prints the terminal's size.
