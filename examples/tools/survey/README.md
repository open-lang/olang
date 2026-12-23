# survey

`survey` reports what is in a directory: files and lines by language, a
bar chart of the largest languages, and the largest files.

```bash
olang examples/tools/survey/main.ol                 # survey the current directory
olang examples/tools/survey/main.ol summary src/    # a specific directory
olang examples/tools/survey/main.ol langs . --top 8 # every language, by lines
olang examples/tools/survey/main.ol files . -n 15   # the largest files
```

It shows how to write a command-line tool:

- `cli` declares the commands (`summary`, `langs`, `files`), each with a
  path argument and a `--top` flag, in one spec. `--help` and the exit
  codes come from the spec.
- `term` draws the colors, the bar chart, the aligned tables and the
  progress bar. When the output is piped, it writes plain text.
- `fs` walks the directory, skipping build and version control folders.

It uses only the stdlib and the embedded packages, so it builds into one
executable that needs no olang installed. `olang doc` makes its
reference page from the `///` and `//!` comments:

```bash
olang build examples/tools/survey/main.ol -o survey
./survey summary src/
olang doc examples/tools/survey/main.ol -o survey.html
```
