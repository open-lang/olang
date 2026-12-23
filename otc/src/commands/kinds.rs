//! The kinds `otc new --kind` makes: the standard layout's starters.
//!
//! Every kind is the same layout (docs/packages.md, "The standard
//! layout"): entries at the package root (`main.ol` for a program,
//! `index.ol` for a library's face), the code under `lib/` (or, for a
//! program with a window, the layers `core/` and `face/` or `tui/`),
//! suites in `tests/`. A kind decides only the first files and the shelf
//! libraries its manifest names; everything can be changed after.
//!
//! Templates are text with one hole, `__P__`, the package's identifier
//! (olang source is full of braces, so `format!` would hide the code).

/// One kind: its name, the words a person picks it by, and what it makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Library,
    Cli,
    Desktop,
    Terminal,
    Web,
    WebBare,
    Service,
    Site,
    Notebooks,
    Game,
    Extension,
}

/// Every kind in the order a menu lists them, with its one line.
pub const KINDS: [(Kind, &str, &str); 11] = [
    (
        Kind::Library,
        "library",
        "A package other projects use: index.ol is its face, lib/ its code",
    ),
    (
        Kind::Cli,
        "cli",
        "A command-line program: main.ol, its commands in lib/",
    ),
    (
        Kind::Desktop,
        "desktop",
        "A desktop app on Loom: core/ for the model, face/ for the window",
    ),
    (
        Kind::Terminal,
        "terminal",
        "A full-screen terminal app on Heddle: core/ and tui/",
    ),
    (
        Kind::Web,
        "web",
        "A web app on the web SDK: JSON API, SQLite and a wasm frontend",
    ),
    (
        Kind::WebBare,
        "web-bare",
        "The same web app on the raw stdlib, every seam written out",
    ),
    (
        Kind::Service,
        "service",
        "An HTTP service: main.ol serves, lib/api.ol answers",
    ),
    (
        Kind::Site,
        "site",
        "A static site on Jumpsuit: content/, pages/ and static/",
    ),
    (
        Kind::Notebooks,
        "notebooks",
        "Notebooks and data: .olmd notebooks, data/, lib/ for what they share",
    ),
    (
        Kind::Game,
        "game",
        "A game on Toad: core/ for the world, main.ol for the scene",
    ),
    (
        Kind::Extension,
        "extension",
        "A library with a Rust extension: index.ol over rust/",
    ),
];

impl Kind {
    /// The kind a name or one of its other words names.
    pub fn parse(word: &str) -> Option<Kind> {
        let word = word.trim().to_ascii_lowercase();
        let alias = match word.as_str() {
            "lib" => "library",
            "app" | "application" | "command" | "command-line" => "cli",
            "gui" | "loom" => "desktop",
            "tui" | "heddle" => "terminal",
            "http" | "api" | "server" => "service",
            "jumpsuit" | "static-site" => "site",
            "notebook" | "data" | "olmd" => "notebooks",
            "toad" => "game",
            "rust" | "ext" => "extension",
            other => other,
        };
        KINDS
            .iter()
            .find(|(_, name, _)| *name == alias)
            .map(|(k, _, _)| *k)
    }

    pub fn name(self) -> &'static str {
        KINDS
            .iter()
            .find(|(k, _, _)| *k == self)
            .map(|(_, n, _)| *n)
            .unwrap_or("cli")
    }

    pub fn summary(self) -> &'static str {
        KINDS
            .iter()
            .find(|(k, _, _)| *k == self)
            .map(|(_, _, s)| *s)
            .unwrap_or("")
    }

    /// The shelf libraries the kind's manifest names.
    pub fn libraries(self) -> &'static [&'static str] {
        match self {
            Kind::Desktop => &["loom"],
            Kind::Terminal => &["heddle"],
            Kind::Web => &["web", "validate"],
            Kind::Site => &["jumpsuit"],
            Kind::Game => &["toad"],
            _ => &[],
        }
    }

    /// The file a person is shown first.
    pub fn entry(self) -> &'static str {
        match self {
            Kind::Library | Kind::Extension => "index.ol",
            Kind::Notebooks => "analysis.olmd",
            _ => "main.ol",
        }
    }

    /// How the made project is run, and how it is tested.
    pub fn run_line(self) -> &'static str {
        match self {
            Kind::Library | Kind::Extension => "olang examples/hello.ol",
            Kind::Cli => "olang main.ol --help",
            Kind::Site => "olang main.ol serve --dev",
            Kind::Notebooks => "olang analysis.olmd",
            _ => "olang main.ol",
        }
    }

    pub fn is_library(self) -> bool {
        matches!(self, Kind::Library | Kind::Extension)
    }
}

/// (relative path, text) for a kind's own files; the web kinds are
/// `super::web`'s. README, .gitignore and the extras are the caller's.
pub fn kind_files(kind: Kind, p: &str) -> Vec<(String, String)> {
    let files: Vec<(&str, &str)> = match kind {
        Kind::Library => vec![
            ("index.ol", LIBRARY_INDEX),
            ("lib/greet.ol", LIBRARY_GREET),
            ("tests/greet_test.ol", LIBRARY_TEST),
            ("examples/hello.ol", LIBRARY_EXAMPLE),
        ],
        Kind::Cli => vec![
            ("main.ol", CLI_MAIN),
            ("lib/commands.ol", CLI_COMMANDS),
            ("tests/commands_test.ol", CLI_TEST),
        ],
        Kind::Desktop => vec![
            ("main.ol", DESKTOP_MAIN),
            ("core/model.ol", COUNTER_MODEL),
            ("face/app.ol", DESKTOP_APP),
            ("tests/model_test.ol", COUNTER_TEST),
            ("tests/app_test.ol", DESKTOP_TEST),
        ],
        Kind::Terminal => vec![
            ("main.ol", TERMINAL_MAIN),
            ("core/model.ol", COUNTER_MODEL),
            ("tui/app.ol", TERMINAL_APP),
            ("tests/model_test.ol", COUNTER_TEST),
        ],
        Kind::Service => vec![
            ("main.ol", SERVICE_MAIN),
            ("lib/api.ol", SERVICE_API),
            ("tests/api_test.ol", SERVICE_TEST),
        ],
        Kind::Site => vec![
            ("main.ol", SITE_MAIN),
            ("content/hello.md", SITE_PIECE),
            ("pages/about.md", SITE_ABOUT),
            ("static/.gitkeep", ""),
        ],
        Kind::Notebooks => vec![
            ("analysis.olmd", NOTEBOOK),
            ("lib/clean.ol", NOTEBOOK_CLEAN),
            ("data/README.md", NOTEBOOK_DATA),
            ("tests/clean_test.ol", NOTEBOOK_TEST),
        ],
        Kind::Game => vec![
            ("main.ol", GAME_MAIN),
            ("core/world.ol", GAME_WORLD),
            ("tests/world_test.ol", GAME_TEST),
        ],
        Kind::Extension => vec![
            ("index.ol", EXTENSION_INDEX),
            ("rust/native/Cargo.toml", EXTENSION_CARGO),
            ("rust/native/src/lib.rs", EXTENSION_LIB),
            ("tests/native_test.ol", EXTENSION_TEST),
            ("examples/hello.ol", EXTENSION_EXAMPLE),
        ],
        Kind::Web | Kind::WebBare => vec![],
    };
    files
        .into_iter()
        .map(|(rel, text)| (rel.to_string(), fill(text, p)))
        .collect()
}

/// A template with its hole filled.
pub fn fill(text: &str, p: &str) -> String {
    text.replace("__P__", p)
}

/// The `[extensions]` table an extension kind's manifest ends with.
pub fn extensions_table(p: &str) -> String {
    format!("\n[extensions]\n{p}_native = {{ path = \"rust/native\" }}\n")
}

/// What `.gitignore` holds for a kind.
pub fn gitignore(kind: Kind) -> String {
    let mut text = String::from("# OS noise\n.DS_Store\n# olang's own folders\n.olang/\n.build/\n");
    match kind {
        Kind::Web | Kind::WebBare => {
            text.push_str("# runtime artifacts\n*.db\nstatic/olang_playground.wasm\n")
        }
        Kind::Site => text.push_str("# the built site\ndist/\n"),
        Kind::Extension => text.push_str("# Rust's builds\ntarget/\n"),
        _ => {}
    }
    text
}

/// The README a kind starts with: what it is, how to run it, where
/// things go.
pub fn readme(kind: Kind, p: &str, files: &[String]) -> String {
    let mut tree = String::new();
    for rel in files {
        tree.push_str(&format!("  {rel}\n"));
    }
    let uses = if kind.is_library() {
        format!(
            "\n## Using it\n\n```bash\notc add ../{p}        # by folder, or shelve it once:\notc shelf add ../{p}\notc add {p}           # then by name, from any project\n```\n"
        )
    } else {
        String::new()
    };
    format!(
        "# {p}\n\n{summary}.\n\n```bash\n{run}      # run it\nolang test             # run the tests\nolang check .          # check the whole project\n```\n\n## Layout\n\n```text\n{p}/\n  olang.toml\n{tree}```\n\n{layout}\n{uses}",
        summary = kind.summary(),
        run = kind.run_line(),
        layout = layout_words(kind),
    )
}

/// The layout's rules, said for a person (the README) and for an agent
/// (CLAUDE.md).
fn layout_words(kind: Kind) -> &'static str {
    match kind {
        Kind::Desktop | Kind::Terminal | Kind::Game => {
            "The project is layered: `core/` holds the model and its rules as pure functions \
(no I/O, nothing from the window), the window's code sits beside it, and `main.ol` only \
starts the program. Tests of `core/` need no window."
        }
        Kind::Library | Kind::Extension => {
            "`index.ol` is the package's face: what `use` finds, re-exports and docs only. The \
code is under `lib/`, one module a file; once several modules belong together they move \
into `lib/<feature>/` with an `index.ol` of their own. Suites in `tests/` import the \
package by its name, as a caller would."
        }
        _ => {
            "Programs live at the root (`main.ol`). The code is under `lib/`, one module a \
file; once several modules belong together they move into `lib/<feature>/` with an \
`index.ol` of their own, and the rest of the project imports that face. Suites live \
in `tests/`."
        }
    }
}

/// CLAUDE.md: the layout's rules for an agent working in the project.
pub fn claude_md(kind: Kind, p: &str) -> String {
    format!(
        "# Working on {p}\n\n{summary}.\n\n```bash\nolang check .     # must be clean\nolang test        # the tests\n{run}\n```\n\n## Where things go\n\n{layout}\n\n- A new module: `lib/<name>.ol` (lower snake case, named for what it is about, never `utils`), a `//!` line saying what it holds, its own `test` blocks for its private functions.\n- A new feature with several modules: `lib/<feature>/index.ol` re-exports what the rest may call; code outside the folder imports `lib.<feature>`, never a module inside it.\n- A suite: `tests/<module>_test.ol`. Fixtures under `tests/fixtures/`; a test writes only to a temporary folder.\n- A benchmark: `bench/<name>.ol` (`otc bench`). A script: `tools/`.\n- A part another project reuses becomes a package of its own in `packages/<name>/`, depended on by path.\n- Dependencies: `otc add <name>` (the shelf), never a path to someone's checkout.\n",
        summary = kind.summary(),
        run = kind.run_line(),
        layout = layout_words(kind),
    )
}

/// tools/verify.sh: what has to pass before a change is done.
pub fn verify_sh(kind: Kind) -> String {
    let mut text = String::from(
        "#!/bin/sh\n# What has to pass before a change is done.\nset -e\ncd \"$(dirname \"$0\")/..\"\nOLANG=\"${OLANG:-olang}\"\n",
    );
    if kind == Kind::Extension {
        text.push_str("\"$OLANG\" ext build\n");
    }
    text.push_str("\"$OLANG\" check .\n\"$OLANG\" test\n");
    text.push_str("if [ -f bench/baseline.json ]; then otc bench --against bench/baseline.json --fail-on-regress; fi\n");
    text
}

const LIBRARY_INDEX: &str = r##"//! __P__: say in a line what this library is for.
//!
//!     use __P__ { greet }
//!     println(greet("world"))
//!
//! This file is the package's face: what `use __P__` finds. It holds
//! re-exports and docs only; the code is under lib/.

share use lib.greet { greet }
"##;

const LIBRARY_GREET: &str = r##"//! Greetings: the first module of __P__. Add modules beside it in lib/;
//! once several belong together, give them a folder with an index.ol.

/// A greeting for `who`.
share fn greet(who: String) -> String = `Hello, ${who}!`

test "a greeting names who it greets" {
    assert_eq(greet("olang"), "Hello, olang!")
}
"##;

const LIBRARY_TEST: &str = r##"// What a caller of __P__ sees: its face, imported by the package's name.
use __P__ { greet }

test "greet is part of the face" {
    assert_eq(greet("world"), "Hello, world!")
}
"##;

const LIBRARY_EXAMPLE: &str = r##"// The smallest use of __P__: `olang examples/hello.ol`.
use __P__ { greet }

println(greet("world"))
"##;

const CLI_MAIN: &str = r##"//! __P__: the command line. `olang main.ol --help` says what it takes.
use lib.commands { run_command }

let code = run_command(os.args())
if code != 0 => os.exit(code)
"##;

const CLI_COMMANDS: &str = r##"//! What __P__ does, one command at a time: functions of the arguments,
//! so tests call them without starting a process.

/// What `--help` prints.
share fn usage() -> String = "usage: olang main.ol <name>\n\nSays hello to <name>."

/// The greeting for `name`.
share fn greeting(name: String) -> String = `Hello, ${name}!`

/// Runs the command line `args` (the script first, as `os.args()` gives
/// it) and answers the exit code.
share fn run_command(args: [String]) -> Int = {
    let name = if len(args) > 1 => args[1] else => "--help"
    if name == "--help" => println(usage()) else => println(greeting(name))
    0
}

test "a name is greeted" {
    assert_eq(greeting("olang"), "Hello, olang!")
}
"##;

const CLI_TEST: &str = r##"use lib.commands { run_command, usage }

test "no arguments prints the usage and succeeds" {
    assert_eq(run_command(["main.ol"]), 0)
    assert(str.contains(usage(), "usage:"))
}
"##;

const COUNTER_MODEL: &str = r##"//! __P__'s state and the moves on it: pure values, no I/O, and nothing
//! from the window, so tests need none.

/// The state a session starts with.
share fn new_model() -> Map = { count: 0 }

/// `model` with one more counted.
share fn with_one_more(model: Map) -> Map = { count: model.count + 1 }

/// The count in words, as the window says it.
share fn count_words(model: Map) -> String = `The count is ${model.count}.`

test "one more counts one" {
    assert_eq(with_one_more(new_model()).count, 1)
}
"##;

const COUNTER_TEST: &str = r##"use core.model { new_model, with_one_more, count_words }

test "the count is said in words" {
    let model = with_one_more(with_one_more(new_model()))
    assert_eq(count_words(model), "The count is 2.")
}
"##;

const DESKTOP_MAIN: &str = r##"//! __P__: starts the window. The program is face/app.ol's.
use face.app { run_app }

run_app()
"##;

const DESKTOP_APP: &str = r##"//! __P__'s window: the view and the messages, over core/model.ol.
use loom { run, window, column, heading, text, button }
use core.model { new_model, with_one_more, count_words }

fn view(model: Map) -> Map = window("main", #{ "title": "__P__", "size": (480, 320) },
    column(#{ "pad": 24, "gap": 12 }, [
        heading(1, "__P__"),
        text("count", count_words(model)),
        button("inc", "Add one", "inc", #{ "primary": true })]))

fn update(model: Map, message: Map) -> (Map, [Any]) = match message.tag {
    "inc" => (with_one_more(model), []),
    _ => (model, [])
}

/// The program: what `run` runs and what tests drive.
share let PROGRAM = #{ "init": (args) => (new_model(), []), "update": update, "view": view }

/// Opens the window.
share fn run_app() -> () = {
    run(PROGRAM)
    ()
}
"##;

const DESKTOP_TEST: &str = r##"use loom.lib.test { drive, click, model }
use face.app { PROGRAM }

test "Add one adds one" {
    let session = drive(PROGRAM) |> click("inc")
    assert_eq(model(session).count, 1)
}
"##;

const TERMINAL_MAIN: &str = r##"//! __P__: starts the terminal app. The program is tui/app.ol's.
use tui.app { run_app }

run_app()
"##;

const TERMINAL_APP: &str = r##"//! __P__ in the terminal: the keys, the messages and the view, over
//! core/model.ol.
use heddle { run, column, text, key, quit }
use core.model { new_model, with_one_more, count_words }

let KEYS = [
    key(["space"], "Add one", "inc"),
    key(["q"], "Quit", "quit")]

fn update(model: Map, message: Map) -> (Map, [Any]) = match message.tag {
    "inc" => (with_one_more(model), []),
    "quit" => (model, [quit()]),
    _ => (model, [])
}

fn view(model: Map) -> Map = column([
    text("title", "__P__"),
    text("count", count_words(model)),
    text("help", "space adds one, q quits")], #{ "gap": 1 })

/// The program: what `run` runs and what tests drive.
share let PROGRAM = #{ "name": "__P__", "init": (args) => (new_model(), []), "update": update, "view": view, "keys": KEYS }

/// Takes the terminal until q.
share fn run_app() -> () = {
    run(PROGRAM)
    ()
}
"##;

const SERVICE_MAIN: &str = r##"//! __P__: an HTTP service. `olang main.ol` serves on 8080 (PORT changes it).
use lib.api { handle }

let port = match str.parse_int(os.env("PORT") ?? "8080") { Ok(n) => n, Err(e) => 8080 }
unwrap(http.serve(port, handle))
"##;

const SERVICE_API: &str = r##"//! The routes: a request in, a response out, so tests call `handle`
//! with a request and no server.

/// The answer to `request` (`method`, `path`, `body`, as http.serve gives it).
share fn handle(request: HttpRequest | Map) -> HttpResponse | String = match request.path {
    "/health" => http.response_with_headers(200, unwrap(json.stringify(#{ "ok": true })), #{ "Content-Type": "application/json" }),
    "/" => "__P__ is running",
    _ => http.response(404, "no route for " + request.path)
}
"##;

const SERVICE_TEST: &str = r##"use lib.api { handle }

test "the root says the service is running" {
    assert_eq(handle({ method: "GET", path: "/", body: "" }), "__P__ is running")
}

test "health answers 200" {
    assert_eq(handle({ method: "GET", path: "/health", body: "" }).status, 200)
}
"##;

const SITE_MAIN: &str = r##"//! __P__: the site. `olang main.ol serve --dev` to write, `olang main.ol build` for dist/.
use jumpsuit { launch }

launch({
    title: "__P__",
    tagline: "Say in a line what the site is for.",
})
"##;

const SITE_PIECE: &str = r##"---
title: Hello
---

The first piece of __P__. Pieces live in content/, flat or a folder a section.
"##;

const SITE_ABOUT: &str = r##"---
title: About
---

What __P__ is, and who writes it.
"##;

const NOTEBOOK: &str = r##"# __P__

Say in a sentence what this notebook works out. Its data is in data/,
and what several notebooks share is in lib/.

```olang
use lib.clean { tidy_rows }

let rows = tidy_rows([#{ "name": "  first ", "value": 1 }, #{ "name": "second", "value": 2 }])
rows
```
"##;

const NOTEBOOK_CLEAN: &str = r##"//! What the notebooks share: cleaning their rows the same way.

/// `rows` with each name's spaces trimmed.
share fn tidy_rows(rows: [Map]) -> [Map] = map(rows, (row) => map_set(row, "name", str.trim(row.name)))

test "names are trimmed" {
    assert_eq(tidy_rows([#{ "name": " a " }])[0].name, "a")
}
"##;

const NOTEBOOK_DATA: &str = r##"# Data

The files the notebooks read. Say where each came from and when, so a
reader can get it again.
"##;

const NOTEBOOK_TEST: &str = r##"use lib.clean { tidy_rows }

test "a row keeps its other values" {
    assert_eq(tidy_rows([#{ "name": "a", "value": 3 }])[0].value, 3)
}
"##;

const GAME_MAIN: &str = r##"//! __P__: the scene and its controls, over core/world.ol.
use toad { game, scene, camera, box, light, look, material, action }
use core.world { new_world, step_world }

fn update(world: Map, message: Map) -> (Map, [Any]) = match message.tag {
    "tick" => (step_world(world, action("move"), message.dt), []),
    _ => (world, [])
}

fn view(world: Map) -> Map = scene(#{ "camera": camera((0.0, 0.0)), "look": look("night") }, [
    box("floor", #{ "size": (1400.0, 900.0), "material": material("stone") }),
    light("ball", #{ "at": world.at, "size": 24.0, "color": "#ffd890", "power": 6.0 })])

game(#{
    "name": "__P__", "size": (1280, 800),
    "init": (args) => (new_world(), []), "update": update, "view": view,
    "actions": #{ "move": ["wasd", "arrows", "stick:left"] },
})
"##;

const GAME_WORLD: &str = r##"//! __P__'s world and its rules: pure, so tests step it without a window.

/// How far the ball goes in a second at full tilt.
share let SPEED = 400.0

/// The world a game starts with.
share fn new_world() -> Map = { at: (0.0, 0.0) }

/// `world` after `dt` seconds of moving in `direction` (a stick's or the
/// keys' (x, y), each from -1 to 1).
share fn step_world(world: Map, direction: (Float, Float), dt: Float) -> Map = { at: world.at + direction * SPEED * dt }

test "standing still stays put" {
    assert_eq(step_world(new_world(), (0.0, 0.0), 1.0).at, (0.0, 0.0))
}
"##;

const GAME_TEST: &str = r##"use core.world { new_world, step_world, SPEED }

test "half a second to the right goes half the speed" {
    assert_eq(step_world(new_world(), (1.0, 0.0), 0.5).at, (SPEED / 2.0, 0.0))
}
"##;

const EXTENSION_INDEX: &str = r##"//! __P__: an olang face over a Rust extension (rust/native, built
//! into the project's own olang by `olang ext build`).
//!
//!     use __P__ { double }
//!     println(double(21))

/// `x` doubled, by the Rust side.
share fn double(x: Int) -> Int = __P___native.double(x)
"##;

const EXTENSION_CARGO: &str = r##"[package]
name = "__P___native"
version = "0.1.0"
edition = "2024"

[dependencies]
olang-ext = "1.1"
"##;

const EXTENSION_LIB: &str = r##"//! __P__'s Rust side: the olang module `__P___native`.
use olang_ext::prelude::*;

#[olang_ext::module(name = "__P___native", doc = "__P__'s Rust side.")]
mod native {
    use super::*;

    /// `x` doubled.
    pub fn double(x: i64) -> i64 {
        x * 2
    }
}

pub use native::module;
"##;

const EXTENSION_TEST: &str = r##"// Runs on the project's own olang: `olang ext build` first.
use __P__ { double }

test "the Rust side doubles" {
    assert_eq(double(21), 42)
}
"##;

const EXTENSION_EXAMPLE: &str = r##"// `olang ext build`, then `olang examples/hello.ol`.
use __P__ { double }

println(double(21))
"##;
