#!/usr/bin/env python3
"""Time several builds of olang on the same programs, in turns.

    benchmarks/compare.py --out OUT.csv [--reps 7] [--only NAME,...]
        LABEL=PATH/TO/olang ... ['native:LABEL=PATH/TO/olang-aot -O2']
        ['early:LABEL=PATH/TO/olang FLAGS']

Every round runs each program once under each build, one after the
other, so a slow minute on the machine falls on all of them. The first
round warms the caches and is thrown away. A program's CHECK lines must
agree between every build and every round, or the program is reported as
failed and gets no numbers.

`native:` entries are builds of the native compiler: each program is
compiled once before the rounds, with the flags after the path (`-O2`
when there are none, as `olang build --native` does), and a program the
compiler refuses is left out of that column.

`early:` entries are builds from before 1.0, too old for the other
programs. They run only `benchmarks/early` and an empty start, with
`let mut` written as `let` (0.23.0 had no `mut`), and the build's own
flags may follow its path. That suite is timed from outside, start-up
included.

A build whose first run of a program takes over 8 seconds is timed for
3 rounds of it.

Programs that print `CHECK` and `MS` time their own measured part. The
others print named rows ("group_by agg ... 3.18 ms"), and each row is a
benchmark of its own. OUT.csv gets one line for each benchmark and build:
median, fastest and slowest, in milliseconds, with the number of rounds,
and the largest resident memory of the process in MB.

Each build gets an OLANG_HOME of its own, so no build reads another's
compile cache. Needs only Python's standard library.
"""

import argparse
import csv
import os
import re
import shlex
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
XLANG = ROOT / "benchmarks/xlang/src"
AOT = ROOT / "olang-aot/bench"
DATA = ROOT / "benchmarks/data"

# suite, name, program, olang's own flags, program arguments
PROGRAMS = [
    *[("xlang", b, XLANG / f"{b}.ol", [], []) for b in
      ("fib", "collatz", "sieve", "nbody", "matmul", "strbuild", "wordfreq", "kmeans")],
    ("records", "particles", AOT / "particles.ol", [], []),
    ("records", "groupby", AOT / "groupby.ol", [], []),
    ("sandbox", "sandbox", ROOT / "benchmarks/sandbox.ol", ["--deny", "net"], []),
    ("peg", "peg", ROOT / "benchmarks/peg.ol", [], []),
    ("pipeline", "pipeline", ROOT / "benchmarks/pipeline.ol", [], []),
    ("frames", "frames", ROOT / "benchmarks/frames.ol", [], ["--", str(DATA / "frames.csv")]),
    ("matrix", "matrix", ROOT / "benchmarks/matrix.ol", [], []),
    *[("early", b, ROOT / f"benchmarks/early/{b}.ol", [], []) for b in
      ("fib27", "while_loop", "results", "pipeline")],
    ("startup", "hello", None, [], []),
]
NATIVE = {"xlang", "records", "early", "startup"}
EARLY = {"early", "startup"}


def make_data(olang):
    DATA.mkdir(exist_ok=True)
    if not (DATA / "sales.csv").exists():
        subprocess.run([olang, "run", "benchmarks/gen_data.ol", "1000000"], cwd=ROOT, check=True)
    frames = DATA / "frames.csv"
    if not frames.exists():
        # the data of frames_pandas.py, without pandas
        import math
        from datetime import datetime, timedelta
        t0 = datetime(1990, 1, 1)
        with open(frames, "w") as f:
            f.write("ts,k,k2,x,y\n")
            for i in range(1000000):
                t = (t0 + timedelta(hours=i)).strftime("%Y-%m-%dT%H:%M")
                x = math.sin(i * 0.001) * 100 + 500 + (i % 97)
                f.write(f"{t},{(i * 7919) % 1000},{(i * 31) % 50},{x!r},{math.cos(i * 0.37) * 10!r}\n")


def run(cmd, env):
    """(stdout, wall ms, largest resident MB) of one run; raises on failure."""
    with tempfile.TemporaryFile("w+") as out, tempfile.TemporaryFile("w+") as err:
        t0 = time.perf_counter()
        p = subprocess.Popen(cmd, cwd=ROOT, env=env, stdout=out, stderr=err)
        _, status, usage = os.wait4(p.pid, 0)
        wall = (time.perf_counter() - t0) * 1000
        p.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        err.seek(0)
        if p.returncode != 0:
            raise RuntimeError((err.read() or out.read()).strip()[-400:] or f"exit {p.returncode}")
        rss = usage.ru_maxrss / (1 << 20 if sys.platform == "darwin" else 1 << 10)
        return out.read(), wall, rss


def rows(suite, name, text, wall):
    """The benchmarks a run reports: {name: ms}, and its checks."""
    if suite in EARLY:
        return {name: wall}, text
    if m := re.search(r"^MS (\S+)", text, re.M):
        return {name: float(m[1])}, re.search(r"^CHECK (.*)", text, re.M)[1]
    if suite == "pipeline":
        got, checks = {}, []
        for line in text.splitlines():
            p = line.split()
            if p and p[0] == "STAGE":
                got[p[1]] = float(p[2])
                # math.round answered a Float in 1.0.0 ("7.0") and answers an Int since
                checks.append(re.sub(r"\.0$", "", " ".join(p[3:])))
            elif p and p[0] == "TOTAL":
                got["whole pipeline"] = float(p[1])
        return got, checks
    got, section = {}, ""
    for line in text.splitlines():
        if line.startswith("query bar"):
            section = "query, "
            continue
        if name == "peg":
            m = re.match(r"\s{2}(json\.parse|peg \w+(?: \(olang engine\))?)\s+([\d.]+)", line)
            if m:
                scale = 0.001 if section else 1.0  # the query bar is in microseconds
                got[section + m[1]] = float(m[2]) * scale
        elif m := re.match(r"(.*?)\s+([\d.]+) ms", line):
            got[m[1].strip()] = float(m[2])
    return got, sorted(got)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", required=True)
    ap.add_argument("--reps", type=int, default=7)
    ap.add_argument("--only", default="")
    ap.add_argument("builds", nargs="+", metavar="LABEL=PATH")
    args = ap.parse_args()
    only = set(filter(None, args.only.split(",")))

    builds = []  # label, kind, path, flags
    for b in args.builds:
        label, path = b.split("=", 1)
        kind, _, label = label.rpartition(":")
        path, *flags = shlex.split(path)
        builds.append((label + (" native " + " ".join(flags or ["-O2"]) if kind == "native" else ""), kind, os.path.abspath(path), flags))
    if any(suite in only or name in only or not only for suite, name, *_ in PROGRAMS if suite in ("pipeline", "frames")):
        make_data(next(p for _, kind, p, _ in builds if not kind))

    work = Path(tempfile.mkdtemp(prefix="olang-compare-"))
    (work / "hello.ol").write_text('println("hello")\n')
    out = []
    for suite, name, program, flags, extra in PROGRAMS:
        if only and name not in only and suite not in only:
            continue
        program = program or work / "hello.ol"
        cmds = {}
        for label, kind, path, own in builds:
            env = {**os.environ, "OLANG_HOME": str(work / f"home-{label.replace(' ', '-')}")}
            if kind == "native":
                if suite not in NATIVE:
                    continue
                exe = work / f"{name}-{label.replace(' ', '-')}"
                made = subprocess.run([path, "build", str(program), "-o", str(exe), *(own or ["-O2"])],
                                      cwd=ROOT, env=env, capture_output=True, text=True)
                if made.returncode != 0:
                    print(f"{name}: {label} does not compile it: {made.stderr.strip()[-300:]}", file=sys.stderr)
                    continue
                cmds[label] = ([str(exe)], env)
            elif kind == "early":
                if suite not in EARLY:
                    continue
                old = work / f"early-{name}.ol"
                old.write_text(program.read_text().replace("let mut ", "let "))
                cmds[label] = ([path, *own, str(old)], env)
            else:
                cmds[label] = ([path, *flags, *own, "run", str(program), *extra], env)
        times, memory, checks, slow = {}, {}, {}, set()
        for rep in range(args.reps + 1):
            order = list(cmds)
            order = order[rep % len(order):] + order[:rep % len(order)]
            for label in order:
                if label in slow and rep > 3:
                    continue
                cmd, env = cmds[label]
                try:
                    text, wall, rss = run(cmd, env)
                    got, check = rows(suite, name, text, wall)
                except (RuntimeError, TypeError) as e:
                    if rep == 0:
                        print(f"{name}: {label} failed: {e}", file=sys.stderr)
                    continue
                checks.setdefault(str(check), set()).add(label)
                if rep == 0:
                    if wall > 8000:
                        slow.add(label)
                    continue
                memory.setdefault(label, []).append(rss)
                for k, v in got.items():
                    times.setdefault((k, label), []).append(v)
        if len(checks) > 1:
            print(f"{name}: CHECKS DIFFER, no numbers: {checks}", file=sys.stderr)
            continue
        for (bench, label), ts in times.items():
            out.append([suite, bench, label, f"{statistics.median(ts):.4g}", f"{min(ts):.4g}",
                        f"{max(ts):.4g}", len(ts), f"{statistics.median(memory[label]):.1f}"])
            print(f"{suite:<9} {bench:<48} {label:<16} {out[-1][3]:>9} ms  ({out[-1][4]} to {out[-1][5]})", flush=True)
    with open(args.out, "w", newline="") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow("suite benchmark build median_ms min_ms max_ms rounds resident_mb".split())
        w.writerows(out)


if __name__ == "__main__":
    main()
