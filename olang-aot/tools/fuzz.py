#!/usr/bin/env python3
"""The compiler's fuzzer: random olang programs, run natively and with
`olang run`, compared by the differential harness.

    olang-aot/tools/fuzz.py [--from SEED] [--count N] [-j N] [--out DIR]
                            [--no-minimize]
    olang-aot/tools/fuzz.py gen SEED          print the program for SEED

Every seed gives the same program on every machine (Python's own
`random.Random(seed)`, nothing else). An even seed makes a typed program
(Int, Float, Bool, String and lists of them, one kind per variable, so the
typed back end takes it); an odd seed an untyped one (variables changing
kind, records, maps, tuples, closures, `match`, Results and `?`, string
functions), for the boxed back end.

Each run takes a new seed range: it starts where the last run on this
machine stopped (the seed is kept in $CARGO_TARGET_DIR/fuzz-next-seed, or
target/), unless --from says where. The programs go to a folder that
differential.sh runs as its corpus (`--corpus`), with its comparison:
stdout, stderr and exit status, byte for byte.

A seed that does not agree is minimized: top-level statements, then lines
inside blocks, are dropped while the case still fails the same way
(`differential.sh --one`) and `olang run` still ends as it did (exit
status, and for an error its message, error-key.pl). An
uncaught error is compared by message and line, not by the report's
layout, which differs between olang run and a binary. The
minimized program and the harness's view of it are left in the output
folder (default: fuzz-findings/ in the target folder), one per seed. Turn a
finding into an olang-aot/tests/programs case by hand, with its expected
output from the tree's own `olang run`.

Exit status: 0 when every seed agrees, 1 otherwise.
"""

import os
import random
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))

# ---- the generator ----------------------------------------------------------

INT, FLOAT, BOOL, STR, LINT, LFLOAT = "Int", "Float", "Bool", "String", "[Int]", "[Float]"
TYPED_KINDS = [INT, INT, INT, FLOAT, FLOAT, BOOL, STR, LINT, LFLOAT]
WORDS = ["a", "bc", "def", "x y", "ol", "", "hé", "42", "-", "Zz"]


class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.typed = seed % 2 == 0
        self.lines = []
        self.vars = []      # (name, kind, mutable) in scope
        self.funcs = []     # (name, [param kinds], return kind)
        self.n = 0
        self.depth = 0      # expression depth
        self.loop_depth = 0
        self.in_template = False

    # -- helpers
    def fresh(self, prefix):
        self.n += 1
        return f"{prefix}{self.n}"

    def chance(self, p):
        return self.r.random() < p

    def pick(self, xs):
        return self.r.choice(xs)

    def vars_of(self, kind, mutable=None):
        return [v for v in self.vars if v[1] == kind and (mutable is None or v[2] == mutable)]

    # -- literals
    def int_lit(self):
        c = self.r.random()
        if c < 0.7:
            return str(self.r.randint(-20, 99))
        if c < 0.97:
            return str(self.r.randint(-100000, 100000))
        # near the edges: checked arithmetic must fail the same way
        return self.pick(["4611686018427387903", "9223372036854775807", "-9223372036854775807",
                          "3037000499", "2147483647"])

    def float_lit(self):
        c = self.r.random()
        if c < 0.6:
            return f"{self.r.randint(-50, 50)}.{self.r.randint(0, 99):02d}"
        if c < 0.8:
            return self.pick(["0.1", "0.2", "1e10", "1.5e-7", "-0.0", "1e300" if self.chance(0.1) else "1e-300", "123456789.125", "2.5", "1e16"])
        return f"{self.r.uniform(-1000, 1000):.6f}"

    def str_lit(self):
        return '"' + self.pick(WORDS) + '"'

    # -- expressions of a kind
    def expr(self, kind):
        self.depth += 1
        try:
            if self.depth > 4:
                return self.leaf(kind)
            return getattr(self, "e_" + {INT: "int", FLOAT: "float", BOOL: "bool", STR: "str",
                                         LINT: "lint", LFLOAT: "lfloat"}[kind])()
        finally:
            self.depth -= 1

    def leaf(self, kind):
        vs = self.vars_of(kind)
        if vs and self.chance(0.7):
            return self.pick(vs)[0]
        return {INT: self.int_lit, FLOAT: self.float_lit, BOOL: lambda: self.pick(["true", "false"]),
                STR: self.str_lit, LINT: lambda: "[" + ", ".join(self.int_lit() for _ in range(self.r.randint(1, 4))) + "]",
                LFLOAT: lambda: "[" + ", ".join(self.float_lit() for _ in range(self.r.randint(1, 4))) + "]"}[kind]()

    def call_of(self, kind):
        fs = [f for f in self.funcs if f[2] == kind]
        if not fs:
            return None
        name, params, _ = self.pick(fs)
        return f"{name}(" + ", ".join(self.expr(p) for p in params) + ")"

    def e_int(self):
        c = self.r.randint(0, 17)
        if c <= 2:
            return self.leaf(INT)
        if c <= 5:
            op = self.pick(["+", "-", "*", "+", "-"])
            return f"({self.expr(INT)} {op} {self.expr(INT)})"
        if c == 6:
            op = self.pick(["/", "%"])
            # mostly a divisor that cannot be zero
            d = self.expr(INT) if self.chance(0.03) else str(self.pick([1, 2, 3, 7, -3, 10, 97]))
            return f"({self.expr(INT)} {op} {d})"
        if c == 7:
            f = self.pick(["abs", "min", "max"])
            return f"abs({self.expr(INT)})" if f == "abs" else f"{f}({self.expr(INT)}, {self.expr(INT)})"
        if c == 8:
            return f"len({self.expr(self.pick([LINT, LFLOAT, STR]))})"
        if c == 9:
            return f"to_int({self.expr(FLOAT)})"
        if c == 10:
            return f"(if {self.expr(BOOL)} => {self.expr(INT)} else => {self.expr(INT)})"
        if c == 11:
            xs = self.expr(LINT)
            return f"{self.index_into(xs)}"
        if c == 12:
            call = self.call_of(INT)
            if call:
                return call
        if c == 13:
            return f"(-{self.expr(INT)})"
        if c == 14:
            return f"(({self.expr(INT)}) % 1000)"
        if c == 15:
            return f"{self.pick(['math.floor', 'math.ceil', 'math.round', 'math.trunc'])}({self.expr(FLOAT)})"
        if c == 16 and not self.typed:
            return self.untyped_int()
        return self.leaf(INT)

    def index_into(self, xs):
        if self.chance(0.01):
            return f"{xs}[{self.expr(INT)}]"
        return f"{xs}[abs({self.expr(INT)}) % len({xs})]" if xs.isidentifier() else f"{xs}[0]"

    def e_float(self):
        c = self.r.randint(0, 11)
        if c <= 2:
            return self.leaf(FLOAT)
        if c <= 5:
            op = self.pick(["+", "-", "*", "+", "*"])
            return f"({self.expr(FLOAT)} {op} {self.expr(FLOAT)})"
        if c == 6:
            d = self.expr(FLOAT) if self.chance(0.03) else self.pick(["2.0", "0.5", "3.0", "-4.0", "10.0"])
            return f"({self.expr(FLOAT)} / {d})"
        if c == 7:
            return f"to_float({self.expr(INT)})"
        if c == 8:
            f = self.pick(["math.sqrt(abs({}))", "math.sin({})", "math.cos({})", "abs({})", "to_float(math.trunc({}))"])
            return f.format(self.expr(FLOAT))
        if c == 9:
            return f"(if {self.expr(BOOL)} => {self.expr(FLOAT)} else => {self.expr(FLOAT)})"
        if c == 10:
            call = self.call_of(FLOAT)
            if call:
                return call
            return self.index_into(self.expr(LFLOAT))
        if c == 11 and not self.typed:
            return f"({self.expr(INT)} + {self.expr(FLOAT)})"
        return self.leaf(FLOAT)

    def e_bool(self):
        c = self.r.randint(0, 8)
        if c <= 1:
            return self.leaf(BOOL)
        if c <= 4:
            k = self.pick([INT, INT, FLOAT, STR])
            op = self.pick(["<", "<=", ">", ">=", "==", "!="] if k != STR else ["==", "!="])
            return f"({self.expr(k)} {op} {self.expr(k)})"
        if c == 5:
            return f"({self.expr(BOOL)} {self.pick(['&&', '||'])} {self.expr(BOOL)})"
        if c == 6:
            return f"(!{self.expr(BOOL)})"
        if c == 7:
            call = self.call_of(BOOL)
            if call:
                return call
        if c == 8 and not self.typed:
            return self.pick([f"str.contains({self.expr(STR)}, {self.expr(STR)})",
                              f"({self.expr(INT)} == {self.expr(FLOAT)})",
                              f"map_has_key(#{{ \"a\": 1, \"b\": 2 }}, {self.expr(STR)})"])
        return self.leaf(BOOL)

    def e_str(self):
        c = self.r.randint(0, 8)
        if c <= 1:
            return self.leaf(STR)
        if c == 2:
            return f"({self.expr(STR)} + {self.expr(STR)})"
        if c == 3:
            return f"to_string({self.expr(self.pick([INT, FLOAT, BOOL, LINT, LFLOAT]))})"
        if c == 4 and not self.in_template:
            self.in_template = True
            parts = []
            for _ in range(self.r.randint(1, 3)):
                parts.append(self.pick(WORDS).replace('"', ""))
                parts.append("${" + self.expr(self.pick([INT, FLOAT, STR, BOOL])) + "}")
            self.in_template = False
            return "`" + "".join(parts) + "`"
        if c == 5:
            return f"(if {self.expr(BOOL)} => {self.expr(STR)} else => {self.expr(STR)})"
        if c == 6:
            call = self.call_of(STR)
            if call:
                return call
        if c >= 7 and not self.typed:
            return self.pick([f"str.to_upper({self.expr(STR)})", f"str.trim({self.expr(STR)})",
                              f"str.replace({self.expr(STR)}, \"a\", \"_\")",
                              f"str.join(str.split({self.expr(STR)}, \" \"), \"+\")",
                              f"typeof({self.expr(self.pick([INT, FLOAT, STR, LINT]))})"])
        return self.leaf(STR)

    def e_lint(self):
        c = self.r.randint(0, 6)
        if c <= 1:
            return self.leaf(LINT)
        if c == 2:
            return "[" + ", ".join(self.expr(INT) for _ in range(self.r.randint(1, 4))) + "]"
        if c == 3:
            return f"({self.expr(LINT)} + {self.expr(LINT)})"
        if c == 4:
            a = self.r.randint(-3, 3)
            v = self.fresh("q")
            return f"map({a}..{a + self.r.randint(1, 6)}, ({v}) => {v} * {self.r.randint(-50, 50)})"
        if c == 5:
            xs = self.vars_of(LINT)
            if xs:
                x = self.pick(xs)[0]
                return f"col.set({x}, abs({self.expr(INT)}) % len({x}), {self.expr(INT)})"
        if c == 6 and not self.typed:
            v = self.fresh("q")
            return self.pick([f"map({self.expr(LINT)}, ({v}) => {v} + 1)",
                              f"filter({self.expr(LINT)}, ({v}) => {v} % 2 == 0)",
                              f"sort({self.expr(LINT)})", f"reverse({self.expr(LINT)})"])
        return self.leaf(LINT)

    def e_lfloat(self):
        c = self.r.randint(0, 3)
        if c <= 1:
            return self.leaf(LFLOAT)
        if c == 2:
            return "[" + ", ".join(self.expr(FLOAT) for _ in range(self.r.randint(1, 4))) + "]"
        return f"({self.expr(LFLOAT)} + {self.expr(LFLOAT)})"

    def untyped_int(self):
        c = self.r.randint(0, 5)
        if c == 0:
            return f"fold({self.expr(LINT)}, 0, (acc, v) => (acc + v) % 100003)"
        if c == 1:
            return f"{{ a: {self.expr(INT)}, b: {self.expr(STR)} }}.a"
        if c == 2:
            return f"(#{{ \"k\": {self.expr(INT)} }}.k ?? 0)"
        if c == 3:
            return f"match {self.expr(INT)} {{ 0 => 1, 1 | 2 => {self.expr(INT)}, n if n < 0 => -n, _ => 7 }}"
        if c == 4:
            return f"sum({self.expr(LINT)})"
        return f"match ({self.expr(INT)}, {self.expr(STR)}) {{ (n, _) => n }}"

    # -- statements
    def emit(self, text, indent):
        self.lines.append("    " * indent + text)

    def any_kind(self):
        if self.typed:
            return self.pick(TYPED_KINDS)
        return self.pick(TYPED_KINDS + [INT, STR])

    def stmt(self, indent, budget):
        n = len(self.vars)
        kinds = list(self.vars)
        opens = self.stmt_inner(indent, budget)
        if opens:
            # what a block bound (a loop's variable too) leaves with it
            self.vars = kinds[:n]

    def stmt_inner(self, indent, budget):
        c = self.r.randint(0, 13)
        if c <= 2:
            k = self.any_kind()
            name = self.fresh("v")
            mut = self.chance(0.5)
            ann = f": {k}" if self.typed and self.chance(0.3) and k in (INT, FLOAT, BOOL, STR) else ""
            self.emit(f"let {'mut ' if mut else ''}{name}{ann} = {self.expr(k)}", indent)
            self.vars.append((name, k, mut))
        elif c <= 4:
            k = self.pick(TYPED_KINDS)
            self.emit(f"println({self.expr(k)})", indent)
        elif c == 5:
            muts = [v for v in self.vars if v[2]]
            if muts:
                name, k, _ = self.pick(muts)
                if not self.typed and indent == 0 and self.chance(0.15):
                    # boxed: a variable that changes kind
                    nk = self.pick([INT, STR, FLOAT, LINT])
                    self.emit(f"{name} = {self.expr(nk)}", indent)
                    self.vars = [(n, nk if n == name else kk, m) for (n, kk, m) in self.vars]
                else:
                    self.emit(f"{name} = {self.expr(k)}", indent)
            else:
                self.emit(f"println({self.expr(INT)})", indent)
        elif c == 6 and budget > 0:
            self.emit(f"if {self.expr(BOOL)} => {{", indent)
            self.block(indent + 1, budget - 1)
            if self.chance(0.5):
                self.emit("} else => {", indent)
                self.block(indent + 1, budget - 1)
            self.emit("}", indent)
            return True
        elif c == 7 and budget > 0:
            v = self.fresh("i")
            a = self.r.randint(-2, 3)
            self.emit(f"for {v} in {a}..{self.pick(['', '='])}{a + self.r.randint(0, 6)} {{", indent)
            self.vars.append((v, INT, False))
            self.loop(indent + 1, budget - 1)
            self.emit("}", indent)
            return True
        elif c == 8 and budget > 0:
            k = self.pick([LINT, LFLOAT])
            v = self.fresh("e")
            self.emit(f"for {v} in {self.expr(k)} {{", indent)
            self.vars.append((v, INT if k == LINT else FLOAT, False))
            self.loop(indent + 1, budget - 1)
            self.emit("}", indent)
            return True
        elif c == 9 and budget > 0:
            v = self.fresh("w")
            self.emit(f"let mut {v} = 0", indent)
            self.emit(f"while {v} < {self.r.randint(0, 5)} {{", indent)
            self.emit(f"{v} = {v} + 1", indent + 1)
            self.vars.append((v, INT, False))  # not assigned by the body
            self.loop(indent + 1, budget - 1)
            self.emit("}", indent)
            return True
        elif c == 10 and not self.typed:
            self.untyped_stmt(indent)
        elif c == 11:
            acc = self.vars_of(INT, True)
            if acc:
                a = self.pick(acc)[0]
                self.emit(f"{a} = ({a} + {self.expr(INT)}) % 1000003", indent)
            else:
                self.emit(f"println({self.expr(STR)})", indent)
        elif c == 12:
            xs = self.vars_of(LINT, True)
            if xs:
                x = self.pick(xs)[0]
                self.emit(f"{x} = col.set({x}, abs({self.expr(INT)}) % len({x}), {self.expr(INT)})", indent)
            else:
                self.emit(f"println({self.expr(LINT)})", indent)
        else:
            self.emit(f"print({self.expr(self.any_kind())})", indent)
            self.emit('println("")', indent)

    def loop(self, indent, budget):
        self.loop_depth += 1
        self.block(indent, budget)
        if self.chance(0.2):
            self.emit(f"if {self.expr(BOOL)} => {{ {self.pick(['break', 'continue'])} }}", indent)
        self.loop_depth -= 1

    def block(self, indent, budget):
        saved = list(self.vars)
        for _ in range(self.r.randint(1, 3)):
            self.stmt(indent, budget)
        self.vars = saved

    def untyped_stmt(self, indent):
        c = self.r.randint(0, 5)
        if c == 0:
            r = self.fresh("rec")
            self.emit(f"let {r} = {{ name: {self.expr(STR)}, n: {self.expr(INT)}, xs: {self.expr(LINT)} }}", indent)
            self.emit(f"println({r})", indent)
            self.emit(f"println({{ ...{r}, n: {r}.n + 1 }})", indent)
        elif c == 1:
            m = self.fresh("m")
            self.emit(f"let mut {m} = #{{ \"a\": {self.expr(INT)}, \"b\": {self.expr(INT)} }}", indent)
            self.emit(f"{m} = map_set({m}, {self.expr(STR)}, {self.expr(INT)})", indent)
            self.emit(f"println({m})", indent)
            self.emit(f"println(map_keys({m}))", indent)
            self.emit(f"for (k, v) in entries({m}) {{ println(`${{k}}=${{v}}`) }}", indent)
        elif c == 2:
            f = self.fresh("cl")
            k = self.expr(INT)
            self.emit(f"let {f} = (x) => x * 2 + {k}", indent)
            self.emit(f"println(map({self.expr(LINT)}, {f}))", indent)
        elif c == 3:
            self.emit(f"println(safe_div({self.expr(INT)}, {self.expr(INT)}))", indent)
            self.emit(f"println(twice_div({self.expr(INT)}, {self.pick(['0', '2', '3'])}))", indent)
        elif c == 4:
            t = self.fresh("t")
            self.emit(f"let {t} = ({self.expr(INT)}, {self.expr(STR)}, {self.expr(BOOL)})", indent)
            self.emit(f"let (ta{self.n}, tb{self.n}, tc{self.n}) = {t}", indent)
            self.emit(f"println(`${{ta{self.n}}} ${{tb{self.n}}} ${{tc{self.n}}}`)", indent)
        else:
            self.emit(f"println(attempt(() => {self.expr(LINT)}[{self.expr(INT)}]))", indent)

    def function(self):
        name = self.fresh("f")
        params = [self.any_kind() if not self.typed else self.pick(TYPED_KINDS) for _ in range(self.r.randint(0, 3))]
        ret = self.pick([INT, INT, FLOAT, BOOL, STR, LINT])
        names = [self.fresh("p") for _ in params]
        annotate = self.typed and self.chance(0.6)
        ps = ", ".join(f"{n}: {k}" if annotate else n for n, k in zip(names, params))
        arrow = f" -> {ret}" if annotate and ret != LINT else ""
        saved = list(self.vars)
        self.vars = [(n, k, False) for n, k in zip(names, params)]
        if self.chance(0.4):
            self.emit(f"fn {name}({ps}){arrow} = {self.expr(ret)}", 0)
        else:
            self.emit(f"fn {name}({ps}){arrow} = {{", 0)
            self.block(1, 1)
            self.emit(self.expr(ret), 1)
            self.emit("}", 0)
        self.vars = saved
        self.funcs.append((name, params, ret))

    def program(self):
        self.emit(f"// fuzz: {'typed' if self.typed else 'untyped'}", 0)
        if not self.typed:
            self.emit("fn safe_div(a, b) = if b == 0 => Err(\"divide by zero\") else => Ok(a / b)", 0)
            self.emit("fn twice_div(a, b) = {", 0)
            self.emit("let q = safe_div(a, b)?", 1)
            self.emit("Ok(q * 2)", 1)
            self.emit("}", 0)
        for _ in range(self.r.randint(1, 4)):
            self.function()
        for _ in range(self.r.randint(8, 22)):
            self.stmt(0, 2)
        return "\n".join(self.lines) + "\n"


def generate(seed):
    return Gen(seed).program()

# ---- running ----------------------------------------------------------------


def tool_paths():
    target = os.environ.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target"))
    olang = os.environ.get("OLANG", os.path.join(ROOT, ".bin", "olang"))
    aot = os.environ.get("OLANG_AOT", os.path.join(target, "release", "olang-aot"))
    return target, olang, aot


def run_one(case_dir, src_dir, name, env):
    """The harness's comparison of one program: its status word."""
    for f in os.listdir(case_dir):
        p = os.path.join(case_dir, f)
        if f not in ("src", "file", "args", "label", "loose_errors"):
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
    with open(os.path.join(case_dir, "src"), "w") as fh:
        fh.write(src_dir)
    with open(os.path.join(case_dir, "file"), "w") as fh:
        fh.write(name)
    with open(os.path.join(case_dir, "args"), "w") as fh:
        fh.write("")
    open(os.path.join(case_dir, "loose_errors"), "w").close()
    subprocess.run(["bash", os.path.join(HERE, "differential.sh"), "--one", case_dir], env=env,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        status = open(os.path.join(case_dir, "status")).read().strip()
        code = open(os.path.join(case_dir, "olang1.code")).read().strip()
        with open(os.path.join(case_dir, "olang1.err"), "rb") as fh:
            key = subprocess.run(["perl", os.path.join(HERE, "error-key.pl")], stdin=fh,
                                 stdout=subprocess.PIPE, text=True).stdout.strip()
    except OSError:
        return "crashed", ""
    # what olang run did: its exit status and, for an error, which error
    # (its message: dropping lines moves the line it names)
    return status, code + " " + (key.rsplit(" | ", 1)[0] if code != "0" else "")


def chunks(text):
    """Top-level statements: a line at column 0 and the lines under it."""
    out = []
    for line in text.splitlines():
        if out and (line.startswith(" ") or line.startswith("}")):
            out[-1].append(line)
        else:
            out.append([line])
    return out


def minimize(text, status, code, work, env):
    """Drop what can go while the case still fails as it did."""
    src_dir = os.path.join(work, "src")
    case_dir = os.path.join(work, "case")
    os.makedirs(src_dir, exist_ok=True)
    os.makedirs(case_dir, exist_ok=True)

    def still(candidate):
        with open(os.path.join(src_dir, "p.ol"), "w") as fh:
            fh.write(candidate)
        return run_one(case_dir, src_dir, "p.ol", env) == (status, code)

    def shrink(units, join):
        # one unit at a time, from the end (later code needs earlier code)
        i = len(units) - 1
        while i >= 0:
            trial = units[:i] + units[i + 1:]
            if trial and still(join(trial)):
                units = trial
            i -= 1
        return units

    blocks = shrink(chunks(text), lambda us: "\n".join(l for u in us for l in u) + "\n")
    text = "\n".join(l for u in blocks for l in u) + "\n"
    # then single lines inside blocks (a line with a brace stays)
    lines = text.splitlines()
    i = len(lines) - 1
    while i >= 0:
        line = lines[i]
        if line.startswith(" ") and "{" not in line and "}" not in line:
            trial = lines[:i] + lines[i + 1:]
            if still("\n".join(trial) + "\n"):
                lines = trial
        i -= 1
    text = "\n".join(lines) + "\n"
    still(text)  # leave the case folder showing the final program
    return text


def main(argv):
    if argv and argv[0] == "gen":
        sys.stdout.write(generate(int(argv[1])))
        return 0
    target, olang, aot = tool_paths()
    start = None
    count = 200
    jobs = min(4, max(1, (os.cpu_count() or 4) // 2))
    out = os.path.join(target, "fuzz-findings")
    do_min = True
    args = list(argv)
    while args:
        a = args.pop(0)
        if a == "--from":
            start = int(args.pop(0))
        elif a == "--count":
            count = int(args.pop(0))
        elif a == "-j":
            jobs = int(args.pop(0))
        elif a == "--out":
            out = args.pop(0)
        elif a == "--no-minimize":
            do_min = False
        else:
            print(__doc__.split("\n\n")[1])
            return 2
    state = os.path.join(target, "fuzz-next-seed")
    if start is None:
        try:
            start = int(open(state).read().strip())
        except (OSError, ValueError):
            start = 1
    for tool in (olang, aot):
        if not os.access(tool, os.X_OK):
            print(f"fuzz: {tool} is missing (see the header of differential.sh)", file=sys.stderr)
            return 2
    os.makedirs(target, exist_ok=True)
    with open(state, "w") as fh:
        fh.write(str(start + count))

    # temporary files under the target folder (or DIFF_TMP), as the harness
    tmp = os.environ.get("DIFF_TMP", os.path.join(target, "tmp"))
    os.makedirs(tmp, exist_ok=True)
    work = tempfile.mkdtemp(prefix="olang-aot-fuzz.", dir=tmp)
    corpus = os.path.join(work, "fuzz")
    os.makedirs(corpus)
    for seed in range(start, start + count):
        with open(os.path.join(corpus, f"seed{seed}.ol"), "w") as fh:
            fh.write(generate(seed))
    print(f"fuzz: seeds {start}..{start + count - 1}")
    env = dict(os.environ, OLANG=olang, OLANG_AOT=aot, DIFF_TMP=tmp, TMPDIR=tmp)
    res = subprocess.run(["bash", os.path.join(HERE, "differential.sh"), "--corpus", corpus, "-j", str(jobs)],
                         env=env, stdout=subprocess.PIPE, text=True)
    report = res.stdout
    failed = re.findall(r"^=== fuzz/seed(\d+)\.ol: (\S+)", report, re.M)
    summary = [l for l in report.splitlines() if l.startswith("differential:")]
    print(summary[-1] if summary else report)
    if not failed:
        shutil.rmtree(work)
        return 0 if res.returncode == 0 else 1
    os.makedirs(out, exist_ok=True)
    env["DIFF_TIMEOUT_S"] = env.get("DIFF_TIMEOUT_S", "60")
    for seed, status in failed:
        seed = int(seed)
        text = generate(seed)
        dest = os.path.join(out, f"seed{seed}")
        shutil.rmtree(dest, ignore_errors=True)
        os.makedirs(dest)
        with open(os.path.join(dest, "original.ol"), "w") as fh:
            fh.write(text)
        line = f"seed {seed}: {status}"
        if do_min:
            mwork = os.path.join(work, f"min{seed}")
            # what olang run did with the original, for the minimizer
            probe = os.path.join(mwork, "probe")
            os.makedirs(os.path.join(probe, "src"))
            os.makedirs(os.path.join(probe, "case"))
            with open(os.path.join(probe, "src", "p.ol"), "w") as fh:
                fh.write(text)
            st, code = run_one(os.path.join(probe, "case"), os.path.join(probe, "src"), "p.ol", env)
            small = minimize(text, st, code, mwork, env) if st == status else text
            with open(os.path.join(dest, "min.ol"), "w") as fh:
                fh.write(small)
            case_dir = os.path.join(mwork, "case")
            for f in ("olang1.out", "olang1.err", "olang1.code", "native.out", "native.err", "native.code",
                      "build.log", "sanitizer.log"):
                if os.path.exists(os.path.join(case_dir, f)):
                    shutil.copy(os.path.join(case_dir, f), dest)
            line += f", minimized to {len(small.splitlines())} lines"
        print(line + f": {dest}")
    shutil.rmtree(work)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
