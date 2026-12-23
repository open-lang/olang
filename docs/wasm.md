# olang in the browser

Part of [the olang book](README.md) · [A tour of olang](tour.md) ·
[Language reference](language.md) · [Standard library reference](stdlib.md) ·
[The data stack](ods.md)

olang also runs inside a web browser, compiled to WebAssembly, a format
every modern browser can run. One olang process can serve the API, the
page, and the olang source for the front end. The browser loads olang
itself and runs that source against the page, so the front end and the
back end are two programs in one language.

This chapter explains how that fits together, the `dom` module that lets
olang work with a page, the patterns for writing olang in the browser,
and a walk through a complete front end. The code here comes from
[`examples/web/app/`](../examples/web/app/), which you can run.

## Table of contents

- [The same language, end to end](#the-same-language-end-to-end)
- [The architecture](#the-architecture)
- [The `dom` module](#the-dom-module)
- [The patterns](#the-patterns)
- [Graphics: the draw-list](#graphics-the-draw-list)
- [Declarative views: the `ui` module](#declarative-views-the-ui-module)
- [Routing and storage](#routing-and-storage)
- [Workers: a second olang, off the main thread](#workers-a-second-olang-off-the-main-thread)
- [Reading a real frontend](#reading-a-real-frontend)
- [Running it](#running-it)
- [The sandbox and its limits](#the-sandbox-and-its-limits)

## The same language, end to end

[`examples/web/app/`](../examples/web/app/) is an issue tracker: a SQLite
store behind a validated JSON API, with a spreadsheet-style grid in
the browser. Start it and look at what the one process serves:

| Route | What it delivers |
|---|---|
| `GET /` | the page: static HTML with empty containers |
| `GET /olang-dom.js` | a small JavaScript shim, the only JavaScript in the app |
| `GET /app.ol` | the frontend: olang source, served as plain text |
| `GET /olang.wasm` | the olang language itself, compiled to WebAssembly |
| `GET /api/...` | the JSON API, handled by the same `http.serve` |

Six more pages use the same shim and link to each other through a shared
navigation bar: `/orbit.html` (an animated canvas scene), `/notes.html` (a
routed single-page application with localStorage persistence),
`/primes.html` (a Web Worker running a second olang instance),
`/charts.html` (the tracker's issues drawn through the viz grammar),
`/gallery.html` (plot SVG and a live draw-list), and `/board.html` (an
operations dashboard built with the `dash` package and viz). Each page also
serves its `.ol` source as plain text, so the source of every demo can be
viewed directly.

The browser fetches the wasm build and the olang source, starts the
language, and runs `app.ol`. From then on olang drives the page:
drawing it, handling clicks and keys, and calling the API are all olang
functions running in the browser. The JavaScript shim loads the program
and carries out its `dom` calls. It is the same file for every app,
because everything specific to the application lives in `app.ol`.

The same `Result` handling, the same `json.parse`, and the same
pipelines and pattern matching work on both sides, so moving logic
between server and browser is a matter of cut and paste. The browser
runs the same interpreter and bytecode tier as the command line, so a
function you debugged at the REPL behaves the same inside the page.

## The architecture

There are three layers: the wasm build, the host imports, and the session that waits for events.

### The wasm build

The engine is an ordinary build of the olang crate for the
`wasm32-unknown-unknown` target, packaged by the small
[`playground/`](../playground/) crate as a cdylib. It contains the
parser, the interpreter, the bytecode tier, and the standard library
minus the operating-system modules, including the entire
[data stack](ods.md).

Two profiles build from it, both with `cargo xtask wasm`, and the next
build of `olang` embeds both:

| Profile | Contents | Raw | gzip | brotli | From olang |
|---|---|---|---|---|---|
| browser | everything above except the `re` module and RSA | 9.2 MB | 2.8 MB | 2.3 MB | `runtime.wasm()` |
| full | the whole standard library, for a playground that runs any program | 10.9 MB | 3.3 MB | 2.7 MB | `runtime.wasm("full")` |

`re` alone is 1.3 MB of the difference, 0.3 MB brotli: a seventh more on
the wire for every page of every app, which a frontend that matches no
patterns does not pay. A program asks which profile it is in, and what
a profile has, with [`runtime.features()`](stdlib.md#runtime-what-this-binary-carries).

The build refuses an artifact that can reach std's unsupported-platform
code: the clock (`Instant::now`, `SystemTime::now`), `thread::sleep`, the
environment, paths, pipes and processes all panic on this target, and a
panic in wasm is a trap that leaves the instance unusable. Time goes
through the host's clocks (`src/clock.rs`) and a wait spins on them, so
no path reaches those panics, and `cargo xtask wasm` fails, naming the
one it found, if one does.

The boundary is a plain C ABI of a few exported functions, with no
binding generator:

| Export | Contract |
|---|---|
| `olang_alloc(len)` / `olang_dealloc(ptr, len)` | the page allocates buffers inside wasm linear memory and writes UTF-8 into them |
| `olang_run(ptr, len)` | parse and evaluate source; returns a result buffer |
| `olang_session_start(ptr, len)` | run source and **keep the interpreter alive** as the page's session |
| `olang_dispatch_event(id)` / `olang_dispatch_event_with(id, ptr, len)` | re-enter the live session for one event, optionally carrying a string payload |
| `olang_dispatch_event_json(id, ptr, len)` | the structured variant: the payload is JSON, parsed into the Map the handler receives |
| `olang_result_free(ptr)` | free a result buffer |
| `olang_handler_count()` | a result buffer `{"live", "registered"}`: the handlers still held (one-shot callbacks leave when they run, an interval's at `clear_interval`, a listener's at `dom.off`, a failed call's at once) |

Every call answers with the same shape: a length-prefixed JSON buffer
carrying `output` (everything the program printed), `value`, `error`,
and timing. Strings cross the boundary as `(pointer, length)` pairs
into linear memory in both directions.
A pointer is an unsigned 32-bit offset, but it crosses as a wasm `i32`,
which JavaScript reads as signed: a host must make it unsigned
(`ptr >>> 0`) wherever one enters JavaScript, or a heap past 2 GiB reads
from the end of memory. The shim's "wasm boundary" block does this for
every export's answer and every import's pointer argument.

### The host imports

A wasm instance can only do what its imports allow, and this one
imports almost nothing: two clocks (`time` needs them), one entropy
source (`random` needs it), and, when the page enables the frontend
role, the `dom` operations, one import per primitive. Each import is a few lines of
JavaScript in the shim implementing one primitive over the real DOM:
`host_dom_query` runs `document.querySelector`, `host_dom_set_html`
assigns `innerHTML`, and so on. Elements cross the boundary as opaque
integer handles the shim mints; olang never holds a DOM object, only a
number naming one.

What olang can touch in the browser is exactly this import list.

### The persistent session and event re-entry

A frontend has to stay alive after its first run, to answer events.
`olang_session_start` therefore parks the
interpreter, still warm, after the program's top level finishes. When
the program registered a handler with `dom.on`, the handler function
was stored in the session's registry under an integer id, and the shim
attached a real DOM listener that calls back into
`olang_dispatch_event_json(id, payload)` with a JSON event object,
parsed on the wasm side into the Map the handler receives. The event
path is:

```text
DOM event → shim listener → dispatch_event_json(id, {type, id, value, …})
        → the parked interpreter calls handler(event_map)
        → the handler queries, fetches, re-renders
```

The same mechanism carries asynchrony. `dom.fetch` hands the shim a
callback id and returns immediately; the shim performs the browser
`fetch`, and when the response arrives it dispatches the body text to
the stored callback. olang needs no event loop of its own: the
browser's loop drives it, one re-entry at a time.

## The `dom` module

The `dom` module does not wrap the DOM object model: it treats the page
as a rendering target with controls. You query elements, wire events,
render by writing HTML, reach for node-level operations when a full
re-render would be too blunt, draw scenes onto canvases, and schedule
work with timers and animation frames. Everything else is ordinary
olang. The full surface, grouped:

| Group | Functions |
|---|---|
| Query & content | `query` / `find` / `query_all`, `get_text` / `set_text`, `set_html`, `morph`, `patch`, `value` / `set_value`, `checked`, `selection`, `values`, `focus` |
| Events | `on(el, event, handler)`: any DOM event name, plus the `enter` alias; `off(el, event)` detaches them; `window()` and `document()` are handles for the events that fire there; `on_error(handler)` hears every failed dispatch |
| Attributes & style | `get_attr` / `set_attr` / `remove_attr`, `set_class`, `class_add` / `class_remove` / `class_toggle`, `set_style`, `measure` |
| Structure | `create`, `append`, `remove`, `insert_before`, `scroll_into_view` |
| Timers & frames | `set_timeout`, `set_interval` / `clear_interval`, `request_frame`, `on_frame` |
| Graphics | `draw(canvas, ops)`: the draw-list ([below](#graphics-the-draw-list)) |
| Navigation & storage | `push_state`, `location`, `on_route`, `storage_get` / `storage_set` / `storage_remove` |
| HTTP | `fetch(method, path, body, callback)`, `fetch_json(…)` |
| Workers | `worker`, `worker_send` / `worker_on`, `worker_close`; inside a worker: `post` / `on_message` |

Per-function signatures live in the
[stdlib reference](stdlib.md#dom-the-browser); this chapter is about
how they compose.

`dom` is the one browser-only module: in a native build every call
reports that it needs the wasm build, the mirror image of `fs`, `os`,
`http`, and `db`, which exist natively and are absent from the browser.

### Elements are handles

`dom.query` returns an opaque handle: pass it back into the other
functions; there is nothing else to do with it. A handle stays
attached to the specific element it named, so a handle taken *before*
a `set_html` re-render points at a node that no longer exists
afterwards. The discipline that follows: query fresh handles inside
handlers, at the moment of use, rather than caching them at startup.
`dom.query` raises when nothing matches; `dom.find` answers `()`
instead, for an element that may be absent.

Three ways to land markup. `set_html` replaces the container's
children. `morph(el, html)` reconciles them with the new markup,
text updated in place, attributes diffed, children matched by a
`data-key` attribute (else by position and tag), so the nodes that did
not change are the nodes the browser keeps, focus and caret included.
`patch(el, node)` does the same from a node tree (the web SDK's view
data) without rendering markup at all.

```olang no-run
dom.set_text(dom.query("#title"), "olang was here")
dom.set_html(dom.query("#list"),
    ["a", "b"] |> map((s) => "<li>" + s + "</li>") |> join(""))
```

### Events are structured Maps

`dom.on(el, event, handler)` registers a handler for any DOM event
name (`click`, `input`, `keydown`, `pointermove`, `submit`, `wheel`,
…) plus `enter`, which fires when Enter is pressed in a field. Every
handler receives the same event Map whatever the event type, so handlers
pick the fields they need:

| Field | Contents |
|---|---|
| `type` | the event name that fired |
| `id`, `value` | the *target* element's id and current value |
| `key` | the key pressed, for keyboard events |
| `x`, `y` | pointer coordinates (client space: pair with `dom.measure` for element space) |
| `alt`, `ctrl`, `shift`, `meta` | modifier flags |
| `data` | a Map of the target's `data-*` attributes |

`intent` is the shim's own: it fires when the pointer rests (about
80 ms) on, or the keyboard focus reaches, the nearest element carrying
`data-intent`, once per carrier until it is left, and its `data` is
that carrier's (`intent`, `intentArgs`). A framework prefetches on it
(and can answer the click's identical rpc from what it fetched).

A repaint is a view transition when the program marks
`<html data-transition>` before it (`dom.set_attr(dom.find("html"),
"data-transition", "1")`): the shim takes the mark off and applies the
patch (and any patch in the same beat, in order) inside
`document.startViewTransition`, so the old frame cross-fades into the
new and elements named alike (`view-transition-name`) move between
them. A focus asked meanwhile lands once the new frame is in. Under
`prefers-reduced-motion`, or in a browser without the API, it patches
at once. A transition the browser skips or aborts (a hidden or busy
document rejects it with `InvalidStateError`) is not an error: the
patch still lands, once, and nothing surfaces as an unhandled
rejection; only a throw from the patch itself is reported, on the
console.

`online`, `offline`, `focus`, and `blur` fire on the window and
`visibilitychange` on the document, and none of them bubbles to the
body: `dom.window()` and `dom.document()` are handles `dom.on` accepts
for them. The event Map of `online` and `offline` carries `online`
(Bool), and that of `visibilitychange` carries `hidden`.

A handler that raises does not end the session. The dispatch answers
its error, the page reports it to `window.olangOnError` when that is
defined and to the handler registered with `dom.on_error` (as `#{
"error", "output", "trap" }`, once the failed dispatch has ended) and
the next event is served as usual. `trap` is true when the runtime
itself trapped under the handler.

`dom.on` is additive, as `addEventListener` is: binding the same
element and event again adds a second listener beside the first, and
both fire. That is on purpose (the web SDK's `mount` binds its
delegating root once, and `viz.tooltip` and `viz.on_mark` share an
element and event) so code that re-binds on every render must first
`dom.off(el, event)`, which detaches every listener `dom.on` attached
to that element for that event (`"*"`: for every event), releases their
handlers, and answers how many it removed:

```olang no-run
fn wire(list: Int) -> () = {
    dom.off(list, "click")
    dom.on(list, "click", (e) => select(e.id))
}
```

A registered handler holds the environment its closure captured, so the
runtime releases each one as soon as nothing can dispatch it: a one-shot
callback (`set_timeout`, `request_frame`, `read_file`, every fetch) when
it runs, an interval's when `dom.clear_interval` stops it, a listener's
when `dom.off` detaches it, and any callback handed to a dom call that
raised (its JavaScript threw, or the element handle was refused)
since the host never took it. A listener on an element a repaint
removed stays registered until `dom.off`: the element may yet be put
back.

Host calls answer where an answer is useful: `dom.focus(el)` says
whether the element holds focus afterwards (a hidden or disabled
control does not take it), `dom.storage_set(k, v)` answers `false` when
the browser refused the write (a full quota) instead of raising into
the handler that was saving, and `dom.patch` answers the `keep` markers
it could not honor along with what the repaint cost.

The target's `id` and `data` arrive even when the listener sits on an
ancestor, so one listener on a container can serve everything inside it.
[Event delegation](#event-delegation) builds on that:

```olang no-run
dom.on(dom.query("#rows"), "input", (e) => {
    update_item(e.id, e.value)
})
dom.on(dom.query("#sky"), "click", (e) => {
    let rect = dom.measure(dom.query("#sky"))
    add_body(e.x - rect.x, e.y - rect.y)
})
```

### `dom.fetch`

`dom.fetch(method, path, body, callback)` issues the request through
the browser and returns immediately; when the response arrives, the
callback receives its body text: parse it with `json.parse` if it
is JSON. A non-empty body is sent with a JSON content type. A network
failure delivers `{"error": "..."}`, so one check of the `error` key
covers the failure path uniformly. The callback receives no status code,
so an API serving a browser client says what happened in the body.

```olang no-run
dom.fetch("GET", "/api/issues", "", (resp) => {
    let parsed = unwrap(json.parse(resp))
    if map_has_key(parsed, "error") => show_error(parsed.error)
    else => render(parsed.items)
})
```

When the response is JSON, `dom.fetch_json` does the parsing: the
callback receives the parsed value, and the error convention is the
same:

```olang no-run
dom.fetch_json("GET", "/api/issues", "", (parsed) => {
    if map_has_key(parsed, "error") => show_error(parsed.error)
    else => render(parsed.items)
})
```

## The patterns

Three patterns keep a browser program short: hold no state in the
program, listen on containers, and escape what you render.

### Stateless frontends

Recall from the language reference that olang closures
[capture by value](language.md#closures-capture-by-value): an event
handler that wrote to a module-level `let mut items` would update its
own snapshot and lose the write. So a small frontend keeps no state in
the program at all. The server is the source of truth for data; the
DOM itself holds the current value of every cell; and each event runs
the same loop:

```text
event → dom.fetch mutation → callback → reload() → GET → render() → one set_html
```

There is no store to keep in step with the screen. When a handler needs a current value, it reads it back from
the page: a status is its button's label, one `dom.get_text` away. The
pattern costs one round trip per action, and program state and the
screen cannot disagree. It suits internal tools and dashboards. When a
page needs state of its own, use a [`cell`](stdlib.md#cell-mutable-locations),
`dom.state_set`, or the [web SDK's store](web-sdk.md).

### Event delegation

A listener on every cell of a table has to be bound again after every
re-render. Events bubble, though, and the event Map names the target, so
one listener on the container is enough: give the elements inside it ids
that encode their action (`del-17`, `adv-17`), and dispatch on the
prefix.

The tracker's whole grid (status cycling, priority cycling, assignee
edits, points edits, deletion, opening the detail drawer, for every
row) runs on two listeners bound once at boot; filters, sort headers,
and the drawer's own controls each add one more on their containers:

```olang no-run
dom.on(dom.query("#rows"), "click", (e) => on_rows_click(e.id))
dom.on(dom.query("#rows"), "change", (e) => on_rows_change(e))
dom.on(dom.query("#filters"), "click", (e) => on_filter_click(e.id))
dom.on(dom.query("#sort-row"), "click", (e) => on_sort_click(e.id))
```

Rows can be re-rendered any number of times: the listeners sit on
the containers, not on the short-lived rows, so nothing needs
rebinding and the registry never grows.

### Escape what you render

`dom.set_html` and `dom.morph` render whatever markup they are
given, so any user-entered text that reaches them must be escaped, or
a title like `<img onerror=...>` becomes code. Apply one small function
wherever you insert text you did not write:

```olang
fn esc(s: String) -> String = s
    |> str.replace("&", "&amp;")
    |> str.replace("<", "&lt;")
    |> str.replace(">", "&gt;")
    |> str.replace("\"", "&quot;")

println(esc("<b>bold & \"quoted\"</b>"))
```

Ampersand first (or the other replacements would be double-escaped),
quotes too (the text may land inside an attribute). The
[`ui` module](#declarative-views-the-ui-module) does this for you:
`ui.esc` is this function, and `ui.html` applies it to every text node
and attribute.

## Graphics: the draw-list

A scene is plain olang data: a list of op maps, submitted with one
`dom.draw(canvas, ops)` call, replayed by the shim onto the canvas 2D
context. The whole frame crosses the wasm boundary once, however many
shapes it holds:

```olang no-run
dom.on_frame((f) => {
    let t = f.delta / 1000.0
    dom.draw(sky, [
        { op: "clear", color: "rgba(11,14,20,0.35)" },
        { op: "circle", x: 360.0, y: 240.0, r: 16.0, fill: "#f5c542" },
        { op: "line", x1: 0.0, y1: 0.0, x2: 60.0, y2: 80.0,
           stroke: "#fff", line_width: 2 }
    ])
})
```

The ops: `clear` (with a color for motion trails, without to wipe),
`rect`, `circle`, `line`, `path` (a `points` list, optionally closed),
`text`, and the transforms `save` / `restore` / `translate` / `rotate`
/ `scale`. Fill and stroke take any CSS color.

Past a few thousand points, JSON itself becomes the cost, so bulk
data has its own lane. `dom.draw_points(canvas, xs, ys, style)` packs
the coordinates into one binary f64 buffer the page reads as a
zero-copy typed-array view: no serialization, no per-point boundary
crossing. `xs`/`ys` are ods Series (the fast lane: the data stack
feeds the graphics pipeline directly) or plain lists; nulls drop
pairwise. The style map picks `mode` (`"points"` or `"path"`),
`color`, `size`, `alpha`, plus a rotation `rot` and an affine
`sx`/`sy`/`tx`/`ty` applied by the page. That makes animation cheap:
compute the data once, and every frame sends the same buffer with new
transform parameters. The gallery spins a 14,000-star galaxy on the
rotation parameter alone and
animates a 50,000-point curtain at frame rate this way, and
`viz.draw` compiles its point and line marks onto this path
automatically.

The frame loop has two speeds. `dom.request_frame(fn)` is one-shot:
re-arm it inside the handler if you want another. `dom.on_frame(fn)`
is the persistent loop: register once at boot, and the handler runs
every frame with a millisecond `delta` for time-based motion. Use the
delta: frames are not always 16.6 ms apart, and a background tab is
throttled. Handlers keep no state (closures capture by value), so the
orbits demo keeps its bodies as JSON in a hidden input, which it loads
and saves each frame.

All `on_frame` handlers
share one animation loop capped near 60fps (a 120Hz ProMotion display
doubles fill rate for no visible gain in a data animation), and
`dom.draw` / `dom.draw_points` skip painting entirely for a canvas
that is scrolled out of the viewport: the handler still runs (your
simulation time advances), but an offscreen canvas costs the GPU
nothing. A canvas can also trade retina sharpness for fill rate with
`data-olang-dpr="1.5"` (or `"1"`) in its markup: a per-frame animated
piece rarely needs a full devicePixelRatio backing store, and the
pixel cost falls with the square of the ratio.

See it whole in [`examples/web/app/static/orbit.ol`](../examples/web/app/static/orbit.ol),
served at `/orbit.html`: five bodies orbiting on trails, and a click
adds a new one at the clicked radius.

For charts, the [data stack](ods.md) runs in this
build, and [`plot`](ods.md#plot-charts-as-svg-text) renders charts as
SVG text, so `dom.set_html(el, plot.line(...))` draws one, with `theme: "dark"` and `responsive: true` making
it fit the page. One level up, the
[`viz` grammar](ods.md#the-viz-grammar) makes a chart a value: a spec
map of data, mark, and column encodings that compiles to plot SVG,
or, via `viz.draw(canvas, spec)`, to a draw-list for point counts SVG
can't carry. Interactivity is the same event delegation as everything
else: `"interactive": true` marks carry their datum as `data-*`
attributes, and `viz.tooltip`, `viz.on_mark` and `viz.brush` listen for
events on them. `/charts.html` draws the tracker's own data that way:
hover a mark to read it, or click a status bar to filter the other
charts. `/gallery.html` collects every kind of chart, with a forecast
you can brush to zoom.

## Declarative views: the `ui` module

`dom.set_html` with string building is fine at small scale,
but a re-render replaces everything in the container, so focus and
cursor position inside it are lost. The tracker uses `dom.morph` with a
`data-key` per row: the same markup, but the browser keeps the rows that
did not change. With the `ui` module (an [embedded package](stdlib.md)
written in olang, loaded with `use ui`) you build the page as a value,
and the module works out what changed.

```olang no-run
use ui { h, hk, render }

fn note_row(n: Map) -> Map = hk(n.id, "div", { class: "note" }, [
    h("span", #{}, [n.text]),
    h("button", { id: "del-" + n.id }, ["x"])
])

fn draw() -> () = render(dom.query("#list"), map(load_notes(), note_row))
```

`h(tag, attrs, children)` builds a node map; strings are text nodes,
escaped on render; `hk` is `h` plus a key that identifies the node.
`ui.html(tree)` renders a tree to an HTML string: pure, no browser
needed, which is why the module's tests run natively. `ui.render(el,
children)` mounts a keyed list and diffs against what it rendered last
time: unchanged children are not touched (input state and focus
survive), changed ones re-render in place, added and removed keys insert
and remove their nodes, and a reorder moves nodes without rebuilding
them. The record of the last render is kept in a `data-ui` attribute on
the mount element.

Build strings when a container is cheap to replace. Use `ui.render` when
the container holds inputs, focus or a scroll position, or when most of
it stays the same from one event to the next. For a whole application,
see [the web SDK](web-sdk.md), whose views, store and components build
on the same functions.

## Routing and storage

`dom.push_state(path)` updates the URL without a reload,
`dom.location()` reads it back as a Map of `path` and `query`, and
`dom.on_route(handler)` fires on back and forward with the same shape.
State kept in the URL can be bookmarked, and the back button works.

`dom.storage_get`, `storage_set` and `storage_remove` wrap localStorage.
A missing key reads as `""`, so pair it with `json.parse` and
`unwrap_or` for a default. `storage_set` answers whether the value was
stored.

[`examples/web/app/static/notes.ol`](../examples/web/app/static/notes.ol),
served at `/notes.html`, uses all of it with `ui.render` in about 70
lines: notes persist across reloads, selecting one writes `?sel=` into
the URL, and the back button unselects it.

## Workers: a second olang, off the main thread

The browser build runs the interpreter and bytecode only (see
[the sandbox section](#the-sandbox-and-its-limits)). For heavy compute
the browser provides threads, and `dom.worker` puts olang on them:

```olang no-run
let w = dom.worker("/primes-worker.ol")
dom.worker_on(w, (m) => show_progress(m))
dom.worker_send(w, { upto: 200000 })
```

`dom.worker(path)` fetches an olang source file and boots it inside a
Web Worker, with its own thread, its own wasm instance and no DOM. The
worker program receives requests with `dom.on_message(handler)` and
sends results with `dom.post(value)`. Values cross as plain maps and
lists (anything `json.stringify` can carry); closures do not.

A worker may `post` while it is still computing, and the messages arrive
as ordinary events, so a long job can report its progress. The demo at
`/primes.html`
([`primes.ol`](../examples/web/app/static/primes.ol) /
[`primes-worker.ol`](../examples/web/app/static/primes-worker.ol)) fills
its progress bar during the count, while a dial driven by `dom.on_frame`
on the main thread keeps turning.

The worker side is loaded by `olang-worker.js`, which the page serves
beside the shim.

## Reading a real frontend

[`examples/web/app/static/app.ol`](../examples/web/app/static/app.ol) is the
tracker's complete frontend: about 330 lines of olang for live search,
status filters, sortable columns, an issue drawer with comments, a stats
strip, and an activity ticker. This section reads it from the top.

**State lives in the DOM.** The client state that must exist (sort
column and order, the active status filter, the selected issue) is
four hidden inputs, read with `dom.value` and written with
`dom.set_value`. No olang variable outlives a handler. `issues_url()`
assembles the query string from that state, and the server does the
filtering, searching, and sorting.

**Rendering is string building.** `row_html(issue)` renders one issue
as a `<tr>`: controls carry their prefixed ids (`open-`, `adv-`,
`pri-`, `asg-`, `pts-`, `del-` plus the issue id). `render_rows` puts
the list on the page with one `morph`, each row keyed by its id, so a
re-sort moves elements and an edit in progress keeps its focus.
`render_stats` renders the `/api/stats` payload (whose quantiles the
server computes on the ods data stack), `render_activity` draws the
audit trail as a ticker, and `render_drawer` fills the detail panel and
shows it with `dom.set_class`.

**The reload loop.** `reload_rows()` GETs `issues_url()` and
re-renders; `patch(id, body)` PATCHes one issue and, in its callback,
reloads, and re-opens the drawer when the patched issue is the
selected one. Every change goes through this pair.

**The delegated dispatchers.** `on_rows_click` branches on the
target-id prefix from the event Map: `open-` opens the drawer, `adv-`
cycles status (reading the current one from the button's own label),
`pri-` cycles priority, `del-` deletes. `on_rows_change` reads the target's `id` and `value` straight
from the event for assignee and points edits; `on_filter_click` and
`on_sort_click` drive the hidden state inputs and reload. Comments
POST and re-open the drawer.

***Boot.** Each `dom.on` at the end of the file binds an element that is
in the page from the start, and a first `reload()` fills the page.

The companion pages, linked from the tracker's header, are smaller
programs to read next: `orbit.ol` (the draw-list and the frame loop),
`notes.ol` (`ui.render`, routing and storage), `primes.ol` with
`primes-worker.ol` (a worker), `charts.ol` and `gallery.ol` (charts), and
`board.ol` (a dashboard built with `dash`, with its filter in the URL).

## Running it

The browser runtime is the wasm the `olang` binary embeds. Release
binaries carry it; from source, `cargo xtask wasm` (or `make wasm`)
builds it and the next `cargo build` or `cargo install --path .` of olang
embeds it, and `cargo xtask install` does both. There is no artifact to
copy into an app:

```bash
cd examples/web/app
olang main.ol            # http://127.0.0.1:7317
```

(The wasm target arrives via `rustup target add wasm32-unknown-unknown`
if it is not installed.) A binary built without the runtime says so at
boot and answers the runtime's URL with a 503 naming the build.

On the server side, each frontend page is a handful of routes in
[`examples/web/app/main.ol`](../examples/web/app/main.ol) (the page, its
`.ol` source, and the shared shim) all serving text read at startup;
the wasm route serves the embedded bytes, `runtime.wasm()`, in the
brotli or gzip form the client accepts:

```olang no-run
let rt = unwrap(runtime.wasm())

fn olang_wasm(req: HttpRequest, params: Map) -> HttpResponse =
    http.response_with_headers(200, rt.br,
        #{ "Content-Type": "application/wasm", "Content-Encoding": "br" })
```

The text routes are served with `Cache-Control: no-store`. The server
reads the files when it starts, so after editing `app.ol`, restart it and
refresh the browser. There is no build step.

## The sandbox and its limits

This section covers what the browser build can reach, how fast it runs, and how it reports failures.

**Capability.** The wasm instance touches nothing but its own linear
memory and its explicit imports. `fs`, `os`, `http`, and `db` are
absent from the browser build, calling them reports exactly that,
and network access exists only as `dom.fetch` / `dom.fetch_json`,
which go through the browser and are therefore subject to the page's
same-origin rules like any other web request. A `dom.worker` instance
is the same sandbox again, minus the DOM: its import surface is
`post` and `on_message`. A page that runs arbitrary code, such as a
playground, runs the engine inside a Web Worker it terminates on
timeout; that is what bounds an infinite loop.

**Speed.** The browser runs the interpreter and the bytecode tier:
the [JIT](ovm.md#the-jit) emits machine code, which a wasm sandbox
cannot run, so it is not in this build. Rendering and fetching do not
need it. Heavy numeric work does, and there are two ways to handle it:
move the function to the server, which runs the same language one
`dom.fetch` away, or run it in a
[`dom.worker`](#workers-a-second-olang-off-the-main-thread) so the page
stays responsive.

**Failure surfaces.** A parse or runtime error at boot renders into
the page; a handler error and everything the program prints go to the
browser console. What the browser cannot do (start a thread, open a
file) is a runtime error the program can catch, never a trap; a
panic in the runtime itself would be one, and `olang_last_panic` then
names it, after which a host starts a fresh instance. `println` debugging works in the browser exactly as
it does natively: open the console.

---

Next: [The data stack](ods.md), which runs in full in the browser, or
[The web SDK](web-sdk.md) for building a whole application.
