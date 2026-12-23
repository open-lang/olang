# Extensions in Rust and Zig

Part of [the olang book](README.md) · [Command-line tooling](tooling.md) ·
[Packages and dependencies](packages.md)

Sometimes the library you need already exists in Rust, or a loop is hot
enough that you want it in Rust or Zig. An extension is a Rust crate or a
Zig file that defines an olang module. A project lists the extensions it
wants in its `olang.toml`, `olang ext build` builds the project its own
olang with those modules inside, and from then on every program in the
project can call them, as it calls `math` or `json`.

Try olang on its own first: the [JIT](ovm.md#the-jit) handles most hot
numeric loops, and [a native build](native.md) needs no second language.

Rust extensions arrived in olang 1.1.2 and [Zig
extensions](#writing-an-extension-in-zig) in 1.2.0. Both are
Experimental: the API an extension is written against may change in a
minor release, and the [changelog](../CHANGELOG.md) says what to change in
the extension. `otc new NAME --kind extension` makes a project
with one to start from.

## Table of contents

- [Using an extension](#using-an-extension)
- [Writing an extension](#writing-an-extension)
- [Values that cross](#values-that-cross)
- [Types of your own](#types-of-your-own)
- [Errors](#errors)
- [Capabilities](#capabilities)
- [Long calls and stopping](#long-calls-and-stopping)
- [Without the macros](#without-the-macros)
- [Testing an extension](#testing-an-extension)
- [Writing an extension in Zig](#writing-an-extension-in-zig)
- [How it works](#how-it-works)
- [What extensions do not do yet](#what-extensions-do-not-do-yet)

## Using an extension

List them under `[extensions]`, then build:

```toml
# olang.toml
[package]
name = "gallery"
version = "0.1.0"

[extensions]
olang-image = "1.2"                                        # crates.io
fastmath = { git = "https://github.com/someone/fastmath", tag = "v1" }
local = { path = "rust/local" }                            # a crate in the project
strdist = { zig = "zig/strdist.zig" }                      # Zig source in the project
```

```bash
olang ext build              # builds .olang/bin/olang, the project's own olang
olang main.ol                # runs on it, with image, fastmath and local in scope
olang ext list               # the modules it carries, their functions and capabilities
```

An entry is a Cargo dependency: a version string, or a table with
`version`, `git` (with `branch`, `tag` or `rev`), `path`, `package`
(when the crate's name differs from the key), `features` and
`default-features`. Any other key is refused by name. A `path` is read
from the project's folder. An extension written in Zig is listed by its
module's name with `zig`, the path of its `.zig` file or of a folder
with `src/root.zig` ([Writing an extension in Zig](#writing-an-extension-in-zig)).

`olang ext build` needs Rust and Cargo ([rustup.rs](https://rustup.rs)).
It writes a small Cargo project under `.olang/ext/`, builds it, and puts
the result at `.olang/bin/olang`; `.olang/` gets a `.gitignore` so none
of it is committed. The first build compiles olang itself and takes a few
minutes; later builds reuse it. `--release` builds with full
optimization, and `--features` and `--no-default-features` choose
olang's own [features](installation.md#cargo-features), as they would
for `cargo build`. A build that names its features lists `jit` among
them to keep the JIT.

From then on the `olang` on your PATH, run anywhere in the project,
hands every command to the project's olang: running, `test`, `check`,
the REPL, the language server. You keep typing `olang`. If
`[extensions]` changed since the last build, it stops and says to run
`olang ext build` again rather than run without the modules the code
expects. `OLANG_NO_HANDOFF=1` runs the PATH olang anyway.

`olang build` of a program in such a project bundles the project's olang,
so the executable it makes carries the extensions and runs on a machine
with no Rust and no olang installed.

Once built, an extension's module reads like any other:

```olang no-run
let img = unwrap(image.open("photo.jpg"))
println(img)                         // Image(4032x3024)
println(img.width)                   // 4032
let small = img.thumbnail(320, 320)
unwrap(small.save("thumb.png"))
```

## Writing an extension

An extension is a library crate that depends on `olang-ext` and has a
`pub fn module() -> olang_ext::Module` at its root. `olang-ext` does not
depend on olang, so an extension builds and tests quickly on its own.
Its version moves with olang's: `olang-ext` 1.2 is olang 1.2.

```toml
# Cargo.toml
[package]
name = "fastmath"
version = "0.1.0"
edition = "2024"

[dependencies]
olang-ext = "1.2"
```

The usual way to write one is `#[olang_ext::module]` over a Rust module
of plain typed functions:

```rust
use olang_ext::prelude::*;

#[olang_ext::module(name = "fastmath", doc = "Small numeric kernels.")]
mod fastmath {
    use super::*;

    /// The dot product of two lists of numbers.
    pub fn dot(a: &[f64], b: &[f64]) -> Result<f64, Raise> {
        if a.len() != b.len() {
            return Err(Raise::new(format!("lengths differ: {} and {}", a.len(), b.len())));
        }
        Ok(a.iter().zip(b).map(|(x, y)| x * y).sum())
    }

    /// `text` as an integer, or an error saying why not.
    pub fn parse_int(text: &str) -> Result<i64, String> {
        text.trim().parse().map_err(|e| format!("{e}"))
    }

    /// `x` raised by `by`, 1 when no `by` is given.
    pub fn bump(x: i64, by: Option<i64>) -> i64 {
        x + by.unwrap_or(1)
    }
}

pub use fastmath::module;
```

```olang no-run
println(fastmath.dot([1.0, 2.0], [3.0, 4.0]))   // 11.0
println(fastmath.parse_int("42"))               // Ok(42)
println(fastmath.parse_int("x"))                // Err("invalid digit found in string")
println(fastmath.bump(1))                       // 2
println(fastmath.bump(1, 10))                   // 11
```

Every `pub fn` in the module is a function of the olang module, with the
same name; other items are left alone. Its parameters say what it takes:

| Parameter | What olang passes |
|---|---|
| `x: T` | The argument, converted to `T` ([below](#values-that-cross)) |
| `s: &str`, `xs: &[T]` | The argument converted to `String` or `Vec<T>`, then borrowed |
| `img: &Image` | A value of the extension's own type, borrowed, not copied |
| `x: Option<T>` at the end | An optional argument: `None` when the call leaves it out |
| `cx: &Ctx` | Not an argument: the call's context, for [stopping](#long-calls-and-stopping) |

The return converts back to olang. A plain value is returned as it is;
a Rust `Result<T, E>` becomes olang's `Ok`/`Err`, so a caller can `match`
it or `unwrap` it. `Result<T, Raise>` is different: its `Err` raises an
error in the program instead of returning one ([Errors](#errors)).

A call with too few or too many arguments raises, naming the function
and the counts (`image.new takes 2 to 3 arguments, got 1`), and an
argument of the wrong type raises naming the parameter
(`fastmath.dot: a must be a List of Float, got String`).

The attribute takes `name` (the olang module's name, required), `doc`,
`caps` ([Capabilities](#capabilities)) and `types`
([Types of your own](#types-of-your-own)). A module's name must be an
identifier and may not be one olang already has: `install` refuses
`math`, a stdlib package's name, or a name another extension took.

## Values that cross

Arguments and results cross as `ExtValue`, and these Rust types convert
both ways:

| olang | Rust |
|---|---|
| `()` | `()` |
| `Bool` | `bool` |
| `Int` | `i64`, and the narrower integers (out of range raises) |
| `Float` | `f64`, `f32`; an `Int` converts to a float too |
| `String` | `String` (`&str` as a parameter) |
| `Bytes` | `olang_ext::Bytes` |
| `List` | `Vec<T>` (`&[T]` as a parameter) |
| a tuple | `(A, B)`, up to four |
| `Map` with string keys | `BTreeMap<String, T>`, `HashMap<String, T>` |
| `()` or a value | `Option<T>` |
| `Ok(x)` / `Err(e)` | `Result<T, E>` |
| a value of the extension's type | `&T` as a parameter, `T` as a result |
| anything | `ExtValue`, unconverted |

Plain values are copied as they cross, so a Rust function never sees an
olang value change under it. A value of the extension's own type is
never copied: olang holds the same `Arc` the Rust code made.

## Types of your own

An extension often needs a value olang does not have: an image, a
parser's state, a handle. Give the type `#[olang_ext::object]`, implement
`ExtObject` for it, and name it in the module's `types`:

```rust
#[olang_ext::object(name = "Acc")]
pub struct Acc {
    pub total: f64,
    pub count: i64,
}

impl ExtObject for Acc {
    fn type_name(&self) -> &'static str { Self::NAME }
    fn display(&self) -> String { format!("Acc({} over {})", self.total, self.count) }
    fn equals(&self, other: &dyn ExtObject) -> bool {
        other.downcast_ref::<Acc>().is_some_and(|o| o.total == self.total && o.count == self.count)
    }
    fn field(&self, name: &str) -> Option<ExtValue> {
        match name {
            "total" => Some(ExtValue::Float(self.total)),
            "count" => Some(ExtValue::Int(self.count)),
            _ => None,
        }
    }
    fn fields(&self) -> &'static [&'static str] { &["total", "count"] }
}

#[olang_ext::module(name = "fastmath", types = [Acc])]
mod fastmath {
    use super::*;

    /// An empty running total.
    pub fn acc() -> Acc { Acc { total: 0.0, count: 0 } }

    /// `a` with `x` added.
    pub fn add(a: &Acc, x: f64) -> Acc { Acc { total: a.total + x, count: a.count + 1 } }

    /// The mean so far.
    pub fn mean(a: &Acc) -> f64 { a.total / a.count.max(1) as f64 }
}
```

In olang the value has its own type name, its display, equality and
fields, and the module's functions whose first parameter takes it are its
methods:

```olang no-run
let a = fastmath.acc().add(2.0).add(4.0)
println(a)              // Acc(6 over 2)
println(typeof(a))      // Acc
println(a.count)        // 2
println(a.mean())       // 3.0
println(a == fastmath.acc().add(2.0).add(4.0))   // true
```

`ExtObject`'s methods all have defaults except `type_name`: without
`display` a value prints as its type name, without `equals` two values
are equal only when they are the same value, and without `field` it has
none. `hash64` lets a value be a map key or a set member. A value may
cross threads (`spawn`, channels); return `true` from `confined`
for one that must stay on the thread that made it, and olang refuses to
move it.

A type's name is the one olang code writes in an annotation, so it
starts with a capital and has letters, digits and `_`, and it cannot
be one of olang's own (`Int`, `String`, `List`, `Map`, `Bytes`,
`Result` and the rest of what `typeof` answers); `install` refuses
such a module, naming the type.

Operators and indexing on an extension's type (`a + b`, `a[i]`) are not
supported yet.

## Errors

There are two kinds of failure, and the return type picks one:

- **An expected failure** the caller should handle (a file that is not
  an image, text that is not a number) returns a Rust `Result<T, E>`:
  olang sees `Ok(value)` or `Err(e)`.
- **A mistake** (a negative width, a list of the wrong length) returns
  `Err(Raise::new(message))`: the program gets a runtime error, which
  `attempt` catches like any other, and olang names the function
  in front of the message (`image.resize: width must be 1 to 65536, got
  0`).

A function can do both: `Result<Result<(), String>, Raise>` raises on a
mistake and returns olang's `Err` on a failure to handle.

A Rust panic inside an extension is a bug in the extension. olang
catches it at the call and raises it as a runtime error that names the
function, what panicked and where (`fastmath.nth panicked: index out
of bounds: the len is 0 but the index is 0 (at src/lib.rs:95:9)`), so
`attempt` can catch it and an uncaught one ends the program as any
error does. A panic in a type's `display` or `field` is caught the
same way. A panic in `Drop` still ends the program. Make every failure
you expect a `Result`: state the panic left half-changed is still
half-changed.

## Capabilities

An extension that touches the outside world says so, and olang holds it
to the same rules as its own modules. Name the capabilities in the
module's `caps`, or on one function with `#[func(caps = [...])]`:

```rust
#[olang_ext::module(name = "image", types = [Image])]
mod image {
    use super::*;

    /// Open a PNG or JPEG file.
    #[func(caps = ["fs.read"])]
    pub fn open(path: &str) -> Result<Image, String> { /* ... */ }

    /// Write the image to a file, its format chosen by the extension.
    #[func(caps = ["fs"])]
    pub fn save(img: &Image, path: &str) -> Result<(), String> { /* ... */ }
}
```

The names are olang's: `fs` (and `fs.read` for reading only), `net`,
`db`, `proc` and `env`. A function with capabilities is checked on every
call, exactly as `fs.write_file` is: `--deny fs`, a project's
`[capabilities]` and a dependency's attenuation all apply, the error
names the function (`capability 'fs' denied: image.save requires it`),
and `--trace-caps` reports it. A function with none is
pure and always allowed.

The declaration is a promise the extension makes, and olang cannot see
inside Rust to check it. Read an extension before you trust it with a
capability its manifest does not name.

A project can give one extension less than the rest of the program,
never more, as it can a dependency. The table is the extension's module
name:

```toml
[capabilities.extensions.image]
fs = "read"        # image may open files, and may not write them
```

A call to one of the module's functions then holds what its caller holds
and this, both: `img.save(path)` raises `capability 'fs' denied:
image.save requires it, and extension 'image' is granted ...`, while the
program's own `fs.write_file` still works. A name that is no extension
this olang carries is an error, so a typo cannot attenuate nothing.

## Long calls and stopping

A call runs on the thread that made it, and the program waits for it.
A call that may run long should take `cx: &Ctx` and ask
`cx.should_stop()` now and then; when it is true, return
`Err(Raise::stopped())`. It becomes true on Ctrl-C, when a `budget`'s
time or calls run out, and when a cancelled task is being stopped, so a
long Rust loop stops the way an olang loop does:

```rust
pub fn primes_below(cx: &Ctx, n: i64) -> Result<i64, Raise> {
    // ...
    while i * i < n {
        if i % 1024 == 0 && cx.should_stop() {
            return Err(Raise::stopped());
        }
        // ...
    }
    // ...
}
```

`should_stop` is cheap, but not free: ask every thousand or so steps,
not every one.

## Without the macros

The macros write a builder call, and you can write it yourself. A
function takes the context and the arguments and returns an `ExtValue`:

```rust
use olang_ext::prelude::*;

fn mean(_cx: &Ctx, args: &Args) -> Result<ExtValue, Raise> {
    let xs: Vec<f64> = args.get(0)?;
    if xs.is_empty() {
        return Err(Raise::new("no values"));
    }
    ret(xs.iter().sum::<f64>() / xs.len() as f64)
}

pub fn module() -> Module {
    Module::new("stats2")
        .doc("Statistics written by hand.")
        .func("mean", &["xs"], mean)
}
```

`args.get::<T>(i)` converts an argument (raising with the parameter's
name when it cannot), `args.obj::<T>(i)` borrows a value of the
extension's type, and `args.raw(i)` is the `ExtValue` itself. A
parameter name ending in `?` is optional. `func_with` takes a
function's capabilities and doc too, `caps` sets the module's, and `ty`
names a type the module makes.

## Testing an extension

Test the Rust as Rust: the functions the macros leave are ordinary
functions, and `module()` returns a value to look into.

```rust
#[test]
fn dot_multiplies_and_sums() {
    assert_eq!(fastmath::dot(&[1.0, 2.0], &[3.0, 4.0]).unwrap(), 11.0);
    let m = fastmath::module();
    assert!(m.validate().is_ok());
    assert_eq!(m.find("bump").unwrap().params, ["x", "by?"]);
}
```

To test it from olang, make a project that lists it by `path`, run
`olang ext build`, and run `olang test` there.

## Writing an extension in Zig

An extension can be written in Zig. It is a namespace of plain typed
functions and one `comptime` block that exports it; `olang ext build`
compiles it with Zig and builds it in beside any Rust ones, and from then
on it is a module like the others: the same calls, errors, capabilities,
stopping and both tiers.

```toml
# olang.toml
[extensions]
strdist = { zig = "zig/strdist.zig" }
```

```zig
// zig/strdist.zig
const std = @import("std");
const ol = @import("olang_ext");

pub const strdist = struct {
    /// Edits that turn a into b.
    pub fn levenshtein(cx: *ol.Ctx, a: []const u8, b: []const u8) !i64 {
        // ...
    }

    /// The same length, or a raise.
    pub fn hamming(cx: *ol.Ctx, a: []const u8, b: []const u8) !i64 {
        if (a.len != b.len) return cx.raise("lengths differ: {d} and {d}", .{ a.len, b.len });
        // ...
    }

    pub fn bump(x: i64, by: ?i64) i64 {
        return x + (by orelse 1);
    }
};

comptime {
    ol.exportModule(strdist, .{
        .name = "strdist",
        .doc = "String distances.",
        .funcs = .{
            .levenshtein = .{ .params = .{ "a", "b" }, .doc = "Edits that turn a into b." },
            .hamming = .{ .params = .{ "a", "b" } },
            .bump = .{ .params = .{ "x", "by?" } },
        },
    });
}
```

Every `pub fn` of the namespace is a function of the module, with the
same name. Zig keeps no parameter names, so `.funcs` names each
function's parameters (one ending in `?` may be left out of a call) and
may give it a `.doc` and `.caps`; the build stops with a message when a
function's names are missing. The module's own `.caps` and `.types` go
beside `.name`. The `olang_ext` module is olang's own `olang_ext.zig`,
given to the build at the version of the olang that builds it, so the
two sides always agree.

Parameters and results convert as in Rust:

| olang | Zig |
|---|---|
| `()` | `void` as a result; `null` of an optional |
| `Bool` | `bool` |
| `Int` | `i64`, and the other integer types (out of range raises) |
| `Float` | `f64`, `f32`; an `Int` converts to a float too |
| `String` | `[]const u8` (UTF-8) |
| `Bytes` | `ol.Bytes` (`.data` is the bytes) |
| `List` | a slice `[]const T` |
| a tuple | a Zig tuple, `struct { i64, []const u8 }` |
| `()` or a value | `?T` |
| `Ok(x)` / `Err(e)` | `ol.Result(T, E)`: `.{ .ok = x }` or `.{ .err = e }` |
| `Map` | a plain struct, as a result: its fields are the keys |
| a value of the extension's type | `*const T` as a parameter, `T` as a result |
| anything | `ol.Value`, unconverted (`kind()`, `asInt()`, `get(key)`, ...) |

A parameter of type `*ol.Ctx` is not an argument but the call: ask
`cx.shouldStop()` in a long loop and return `error.Stopped` when it is
true. A function that returns an error union raises when it returns an
error: `cx.raise("...", .{...})` raises with a message (olang names the
function in front of it), `error.Stopped` stops, and any other error
raises with its name (`error.NotReady` is `strdist.f: NotReady`).

Arguments, and slices and text made for them, last for the call:
copy what you keep. Memory a call needs only while it runs comes from
`cx.arena()`, which olang frees when the call returns; return a slice
made there and olang copies it. A Zig panic ends the program: unlike a
Rust panic, it does not unwind, so olang cannot catch it.

A type of the extension's own is a struct with `pub const olang_name`,
listed in `.types`. Its plain fields (numbers, bools, text) are its olang
fields, or the ones `pub const olang_fields` names; `display(self,
out: ol.Text)`, `eql`, `hash` and `deinit` are used when it has them.
A value returned to olang is copied into memory from `ol.allocator` and
belongs to olang from then on: what it points to must be its own (made
with `ol.allocator` and freed in `deinit`), never the call's.

```zig
pub const Index = struct {
    pub const olang_name = "Index";
    pub const olang_fields = .{"size"};

    words: [][]const u8,
    size: i64,

    pub fn display(self: *const Index, out: ol.Text) void {
        out.print("Index({d} words)", .{self.size});
    }

    pub fn deinit(self: *Index) void {
        for (self.words) |w| ol.allocator.free(w);
        ol.allocator.free(self.words);
    }
};
```

A value may cross threads; a type whose values must not says
`pub const olang_confined = true;`.

`olang ext build` needs Zig 0.17 (from
[ziglang.org](https://ziglang.org/download/)) beside Rust, and says so
when it is missing or another version; `OLANG_ZIG` names a `zig` that is
not on PATH. The Zig is built ReleaseSafe, keeping its safety checks, or
ReleaseFast with `--release`; `OLANG_ZIG_OPTIMIZE` chooses another mode.
A Zig extension uses Zig's standard library, not Zig packages of its own
yet.

`olang-strdist` is a Zig extension published as a crate: a small Rust
crate whose `build.rs` calls `olang_ext::zig::build("strdist",
"src/strdist.zig")` and whose `lib.rs` is `olang_ext::zig_module!(strdist);`.
That is how to publish one, and it is listed like any crate
(`olang-strdist = "1.2"`).

Under it is a C ABI, `olang_ext.h` in the `olang-ext` crate: a module
exports `olang_ext_module_NAME`, which returns a description of its
functions and types, and reads and makes values through a table of
functions olang hands it. A module in C, or any language that can make
a C function, can be written against it the same way.

## How it works

olang has no runtime loading of native code; an extension is compiled
in. `olang ext build` writes `.olang/ext/` as a Cargo project whose
whole `main` is:

```rust
fn main() {
    olang::ext::install(vec![image::module(), fastmath::module()])
        .unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) });
    olang::cli::main();
}
```

A Zig extension is built in the same way: `olang ext build` writes a
small crate for it under `.olang/ext/zig/`, whose build script compiles
the Zig to a static library and whose `module()` reads its description
through the C ABI.

`olang` here is olang itself as a library (`olangc` on crates.io, at
exactly the running olang's version), so the project's olang is the
same olang with modules added. `install` checks every module (its name,
its functions' parameters, the API version it was built for, clashes
with olang's own names and with each other) before any program runs,
and refuses a bad one by name.

Both of olang's tiers, the tree-walker and the bytecode VM, call an
extension's functions through the same table as the built-in modules,
so a call costs what a call to `math.sqrt` costs plus the conversion of
its arguments.

## What extensions do not do yet

- **Call back into olang.** An extension cannot call an olang function:
  passing one raises (`is a function: extensions do not call olang
  functions`). Callbacks are planned for a later minor.
- **Operators and indexing** on an extension's type.
- **Async.** A call blocks its thread; run a slow one with `spawn`.
- **Load at runtime.** An extension is compiled into the project's olang,
  never loaded from a shared library.
