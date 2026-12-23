# oshell

A Unix-like shell written in olang. The loop reads a line with
`os.read_line`, pipelines pass one command's output to the next through
`os.exec`, and the builtins use `fs`, `os` and `re`. No operation calls
another shell.

```bash
cd examples/tools/oshell
olang main.ol
```

```
oshell 1.0 — a Unix-like shell written in olang. 'help' lists builtins; ctrl-d exits.
you@host:~/Code/olang/examples/tools/oshell$ cat data.txt | grep two >> hits.log && echo saved
```

## What works

- Pipelines, `a | b | c`, with builtins and external commands mixed.
- Redirection: `< in.txt`, `> out.txt`, `>> append.txt`.
- Sequencing with `;`, `&&` and `||`, which stop early as a shell does.
  `$?` holds the last exit code, and 127 means command not found.
- Expansion of `$VAR`, `${VAR}`, `$?`, a leading `~`, and the globs `*`
  and `?`. As in bash, a glob that matches nothing stays as it is.
- Quoting. Single quotes are literal, double quotes group but expand,
  and `\` escapes. Adjacent pieces join, so `--name="a b"` is one word.
- 27 builtins: `cd pwd ls cat echo head tail grep wc mkdir rm cp mv
  touch env export unset alias unalias history which type sleep true
  false help exit`. Anything else is looked up in `PATH`.
- History, kept in `~/.oshell_history` between sessions.

You can also drive it from a script: `printf 'ls -l\nexit\n' | olang
main.ol`.

## Layout

| File | Role |
|---|---|
| `main.ol` | state, the prompt, the read loop, running pipelines |
| `lib/lexer.ol` | a line into tokens: quoting, operators, comments, escapes |
| `lib/parse.ol` | tokens into pipelines; `$`, `~` and glob expansion |
| `lib/builtins.ol` | the builtins |

## Limits

There is no job control (`&`, `fg`, ctrl-z), no subshell or command
substitution, and no `VAR=x cmd` prefix. Each stage of a pipeline runs
to completion before the next one starts. Redirections apply to the
whole pipeline.
