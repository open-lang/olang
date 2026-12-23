# Benchmark results by olang version

`history.csv` has the benchmark tables the project published before
1.2.0, 1,126 numbers, each with the olang version that produced it. They
were collected from the git history of the README, the book and the
benchmark files.

The numbers were taken on different days with different machine loads,
and until September the machine is often given only as "Apple silicon
laptop". They show what was published. A fair comparison of two versions
needs both timed on one machine in one sitting.

[1.2.0.md](1.2.0.md) is that comparison for 0.23.0, 1.0.0, 1.1.3 and
1.2.0, measured on 23 December 2026. `1.2.0.csv` has every version's
numbers, `1.2.0-native.csv` native builds at `-O2` and `-O3`, and
`1.2.0-others.csv` the other languages, pandas, Polars and
NumPy. [`compare.py`](../compare.py) runs the same comparison again for
any set of olang binaries; its first lines say how.

## The columns of history.csv

| Column | Meaning |
|---|---|
| `olang` | the version that produced the number |
| `version_from` | `stated`: the text beside the number names the version. `commit`: the text doesn't, so it is the version in `Cargo.toml` at the commit that published it |
| `shipped_in` | the first release that has the commit (1.2.0 for the native compiler's) |
| `published` | the commit's date. The day of the measurement is known only where `note` gives it |
| `suite`, `benchmark` | the table the number was in, and its row |
| `measured` | the table's column: an olang tier, a thread count, or another language or library |
| `value`, `unit` | the number |
| `note` | what else the table's cell said |
| `machine`, `method` | as published; empty or "not stated" where the text didn't say |
| `commit`, `source` | where to read the original |

A version `commit` gives is the last one released when the code was
measured, and the code usually had unreleased work on top of it. That
work is in `shipped_in`. The cross-language table of 30 August is an
example: `Cargo.toml` said 0.78.0, and the engine measured there shipped
as 0.79.0.

## What is left out

- The figures of June and July 2025 (0.9 to 0.18), such as "9.74x
  average speedup". They came with no program, machine or method, and
  some were targets written beside results. No version can be shown to
  have produced them.
- Speedups and verdicts ("2.7× ahead"), because they follow from the
  times.
- Tables that repeat earlier numbers. The rewrite of the performance
  chapter in October moved several tables without measuring again. The
  numbers are listed once, at the commit that first had them.
- Tables of other things: the row counts where work goes parallel,
  the size of the browser runtime, and how long the native compiler takes
  to rebuild.
- Single figures in prose. Those are in
  [CHANGELOG.md](../../CHANGELOG.md), under the release they describe.
