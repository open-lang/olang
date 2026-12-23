# watch

`watch` reruns a command on an interval and streams its output, like the
Unix `watch(1)`, or runs a pipeline, until you press Ctrl-C.

```bash
olang examples/tools/watch/main.ol "date +%T"           # stream a command, every 800ms
olang examples/tools/watch/main.ol -n 500 "seq 3"       # every 500ms
olang examples/tools/watch/main.ol -c 5 "uptime"        # stop after 5 runs
olang examples/tools/watch/main.ol --pipe "ls | wc -l"  # run a pipeline
```

It shows how a program handles other processes:

- `proc.spawn` starts the command, `proc.read_line` reads its output a
  line at a time as it arrives, and `proc.wait` returns the exit code.
- With `--pipe`, the command is split on `|` and `proc.pipeline` runs
  it, each stage's output wired to the next one's input. Every stage's
  exit code is shown, green for `0` and red for a failure.
- `os.on_interrupt` traps Ctrl-C. The loop checks `os.interrupted`
  between runs and every 50ms while it waits, then prints the run count
  and the last exit code.

The command is split on spaces, with no shell and no quoting. Without a
terminal (piped, or under the [example runner](../../run_all.ol)) nobody
can press Ctrl-C, so a watch with no `--count` stops after two runs.

It uses only the stdlib and the embedded packages, so it builds into one
executable:

```bash
olang build examples/tools/watch/main.ol -o watch
./watch --pipe "ps ax | wc -l"
```
