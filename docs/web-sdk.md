# The web SDK

Part of [the olang book](README.md) · [olang in the browser](wasm.md) ·
[Packages and dependencies](packages.md)

A web app usually means two programs in two languages: a server, and
JavaScript in the browser, with an API between them that both sides
have to agree on. The web SDK lets you write both halves in olang. One
process serves a JSON API and the page, the browser runs your olang
front end, and one table of routes names every call between them.

A working app is two small files. The SDK is a library called `web`, in
the `frameworks/web-sdk` folder of the olang repository. It has three
main parts: views written as data, a store for the page's state, and the
route table.

## Table of contents

- [Setting up](#setting-up)
- [A complete application](#a-complete-application)
- [The five ideas](#the-five-ideas)
- [Views as data](#views-as-data)
- [The route table](#the-route-table)
- [Options for `serve`](#options-for-serve)
- [The browser side](#the-browser-side)
- [Forms](#forms)
- [The data layer](#the-data-layer)
- [The store](#the-store)
- [The first paint](#the-first-paint)
- [The bundle](#the-bundle)
- [Server push](#server-push)
- [Testing](#testing)

## Setting up

Put the SDK on your shelf once, from a clone of the olang repository.
Any project can then use it. The scaffold also uses the `validate`
library.

```bash
git clone https://github.com/open-lang/olang
otc shelf add olang/frameworks/web-sdk
```

`otc new --web notes` writes a small working app: a notes page with a
form, a table and an API. To start from nothing instead, run
`otc add web` in a project of your own. [Packages and
dependencies](packages.md) explains the shelf.

## A complete application

The server:

```olang no-run
use web { serve, rpc, open_db, rows, one, insert_row }

let conn = open_db("app.db", [[
    "CREATE TABLE todos (id INTEGER PRIMARY KEY, title TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0)"
]])

let routes = [
    rpc("todos.list", (req, p) => rows(conn, "SELECT * FROM todos ORDER BY id", [])),
    rpc("todos.create", (req, p) => {
        let payload = unwrap(json.parse(req.body))
        let id = insert_row(conn, "todos", { title: payload.title, done: 0 })
        one(conn, "SELECT * FROM todos WHERE id = ?", [id])
    })
]

serve({ title: "todos", routes: routes, client: "client.ol", port: 7500 })
```

The client, in `client.ol`. `serve` bundles it with the parts of `web`
it imports:

```olang no-run
use web { mount, action, apply, call, input_value,
          stack, card, btn_primary, div, input, h1 }

fn view(s: Map) -> Map = stack([
    h1(#{}, ["todos"]),
    card([div({ class: "row" }, [
        input({ id: "title", class: "field-input" }),
        btn_primary("Add", "add")
    ])]),
    stack(map(s.todos, (t) => card([t.title])))
])

fn refresh() -> () = call("todos.list", #{}, (r) =>
    match r { Ok(ts) => { apply((s) => map_set(s, "todos", ts)) }, Err(m) => () })

action("add", (ev) =>
    call("todos.create", { title: input_value("title") }, (r) => refresh()))

mount("#app", view, { todos: [] })
refresh()
```

Run it with `olang main.ol` and open `http://127.0.0.1:7500`. `serve`
provides the rest: the HTML page, a stylesheet that follows the system's
light or dark setting, the JavaScript shim, the WebAssembly runtime, and
request logging. Every API answer is `{ "data": ... }` on success, or
`{ "error": { "code", "message", "details?" } }` on failure.

## The five ideas

The rest of the SDK is built from these five.

1. **Views are data.** An HTML tree is plain maps and lists. An element
   is `#{ "tag", "attrs", "children" }`, so a framework can transform,
   inspect or compare views like any other data. Rendering escapes text
   by default, and `raw` is the one way to opt out.
2. **`mount` and re-render.** There is one place where data becomes
   what you see. A repaint hands the new node tree to the browser side
   as data (`dom.patch`), and the host compares it with the live page.
   No markup is built on the wasm side or parsed on the page. Text is
   updated in place, attributes are compared, and children are matched
   by `data-key` (or else by position and tag). The nodes that didn't
   change are the ones the browser keeps, along with their focus, caret,
   scroll position or open select. Give list rows a `"data-key"` and
   reordering moves their elements instead of rebuilding them, so a
   moved row keeps the focus and caret of a control inside it, which a
   browser would otherwise drop. Wrap a subtree in `memo(key, inputs,
   build)` and it is neither rebuilt nor compared while its inputs stay
   the same. Events are delegated, so nothing needs re-binding either
   way.
3. **One store.** `apply(f)` transforms the state and repaints. State
   lives in a cell on the wasm side and never crosses into JavaScript
   and back, so it keeps its olang shape exactly.
4. **One route table.** `route` and `rpc` declare each endpoint once.
   The server dispatches them, and the browser calls them by name.
5. **`render` works on both sides.** The same view data renders on the
   server (pages, emails, static sites) and in the browser.

## Views as data

A tag is a function of its attributes and its children, and it returns a
node: a map. `render` turns a node into HTML.

```olang no-run
use web { div, span, render, escape }

let node = div({ class: "card" }, ["hello ", span(#{}, ["world"])])
testing.assert_eq(render(node), "<div class=\"card\">hello <span>world</span></div>") |> unwrap
testing.assert_eq(escape("<b>"), "&lt;b&gt;") |> unwrap
```

Children may be nodes, strings, or lists (spliced), so `map(...)`
results drop straight in. Text and attribute values are escaped on
render. A node keeps its children as they were given (nested lists,
bare strings, fragments) and the two readers of a tree, `render` and
the browser's patcher, flatten as they walk; code that inspects a tree
reads `children_of(node)`, the flat list of nodes.

`el(tag, attrs, children)` makes an element the SDK has no function for,
and `void_el(tag, attrs)` one that has no children. `@when(cond, node)`
builds its node only when the condition holds, so
`@when(t != (), span(#{}, [t.id]))` is safe when `t` is `()`. It is a
macro; import it by its name, `use web { when }`.

### Every tag, and a whole document

Every element of a page has a helper named as its tag: the document
(`html`, `body`, `title`, `style`, `script`, `noscript`, `template`),
the sections (`main`, `article`, `aside`, `section`, `header`,
`footer`, `nav`, `address`, `hgroup`, `search`, `h1`–`h6`), grouping
(`div`, `p`, `blockquote`, `figure`, `figcaption`, `pre`, `ul`, `ol`,
`menu`, `li`, `dl`, `dt`, `dd`), text (`a`, `span`, `strong`, `em`,
`b`, `i`, `small`, `mark`, `code`, `kbd`, `samp`, `abbr`, `cite`,
`sub`, `sup`, `del`, `ins`), media (`picture`, `video`, `audio`,
`iframe`, `canvas`), tables (`table`, `caption`, `colgroup`, `thead`,
`tbody`, `tfoot`, `tr`, `th`, `td`), forms (`form`, `fieldset`,
`legend`, `label`, `button`, `select`, `optgroup`, `option`,
`datalist`, `textarea`, `output`, `progress`, `meter`) and disclosure
(`details`, `summary`, `dialog`). Each takes `(attrs, children)`.

The void elements take `(attrs)` and nothing else, and render with no
closing tag: `link`, `base`, `input`, `img`, `source`, `track`,
`embed`, `area`, and `br()`, `hr()`, `wbr()`, which carry none.

Four tags end in an underscore, because olang already gives their
names to something every file reaches: `head_` (the builtin `head`),
`meta_`, `time_` and `col_` (the modules). A module's functions are
visible to the code of every module that loads it, so a `time` here
would shadow the `time` module there.

An attribute renders by its value:

| Value | Renders |
|---|---|
| a string or number | `name="value"`, escaped |
| `true` | `name`, bare (`disabled`, `open`, `defer`) |
| `false` or `()` | nothing |

`document(root)` puts the doctype before an `html` element, so a page
with its whole head is written without markup. The text of `script`
and `style` is written as it is, since the browser does not unescape
it; a closing tag inside it, `</script` in any case, is written
`<\/script`, which means the same to JavaScript and CSS and closes
nothing.

```olang no-run
use web { document, html, head_, body, title, meta_, link, script, main, article, h1, time_, render }
let d = document(html({ lang: "en" }, [
    head_(#{}, [
        meta_({ charset: "utf-8" }),
        title(#{}, ["Notes"]),
        meta_({ name: "description", content: "What changed" }),
        link({ rel: "canonical", href: "https://example.org/notes" }),
        script({ type: "module" }, ["if (1 < 2) start()"])
    ]),
    body({ class: "notes" }, [main(#{}, [article(#{}, [
        h1(#{}, ["Notes"]),
        time_({ datetime: "2026-10-24" }, ["24 October"])
    ])])])
]))
let out = render(d)
testing.assert_eq(str.starts_with(out, "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">"), true) |> unwrap
testing.assert_eq(str.contains(out, "<script type=\"module\">if (1 < 2) start()</script>"), true) |> unwrap
testing.assert_eq(str.contains(out, "<time datetime=\"2026-10-24\">24 October</time>"), true) |> unwrap
```

`page(title, head_extra, body)` is the short form: a head with the
charset, the viewport and the title, then `head_extra` (nodes, or
markup as a string) and the body node. A page whose `html` or `body`
needs attributes is a `document`.

### Keeping what did not change

Three forms skip work a repaint does not need. Each names its subtree
with a key, which becomes the element's `data-key`.

| Form | Rebuilds |
|---|---|
| `memo(key, inputs, build)` | when `inputs` differ, by value, from the last repaint's |
| `memo_list(key, items, key_of, inputs_of, row)` | the rows whose own `inputs_of(item)` changed; answers the row nodes, to splice into any container |
| `volatile(key, build)` | always, leaving no stamp a later `memo` of the key could match: "rebuild while this holds" as a call: `if editing => volatile("row", build) else => memo("row", inputs, build)` |

A kept subtree crosses to the page as a marker, and the browser leaves
the element exactly as it is, moving it if the order changed. A
`memo_list` that moved nothing costs one comparison and one marker for
all its rows. `memo` with `inputs` of `()` is `volatile`. Rendered to
markup (the server, a static preview) every form builds.

Whether a kept element is still on the page is the patcher's question:
`dom.patch` answers `#{ "missing": [keys], "nodes", "bytes",
"serialize_ms", "patch_ms" }`, and a `keep` it could not honor, a memo
stamped while its subtree was off the page, is named in `missing`.
`rerender` drops those stamps and paints once more, so a stale memo
costs one extra pass rather than a subtree that never appears, and no
repaint pays a selector scan per memo.

## The route table

`route("GET", "/todos/:id", handler)` declares an endpoint; `:id` is
captured into the handler's second argument. `rpc("todos.create",
handler)` declares one at `POST /api/rpc/todos.create`, which the
browser calls by name. The table is indexed when the server starts, so
an exact path is one lookup however many routes there are, and only
routes with a `:param` are walked.

What a handler returns decides the response:

| Handler returns | The client gets |
|---|---|
| a plain value | 200 with `{ "data": value }`; a map is data whatever its keys |
| `not_found("todo 7")` | 404, naming what is missing |
| `invalid(problems)` | 422, with the problems as `details` |
| `Err(message)` | 500: use it for a failure, and `not_found` for a missing row |
| a response, from `http.response` or `json_response` | that response as it is |
| `#{ "status", "body" }` or `#{ "status", "body_file" }` | the same, with the file streamed |
| `http.defer()` | nothing yet: see [Server push](#server-push) |

A path with no route is a 404 in the same JSON shape. A path that has
routes for other methods is a 405 with an `Allow` header. A `HEAD`
request is answered by the `GET` route. `req.remote_addr` is the other
end of the connection, as `ip:port`.

Your routes come before the ones `serve` adds, so an app can declare its
own page at `/`, or serve its own copy of an asset.

## Options for `serve`

`serve(config)` blocks until the server stops. Every key is optional.

| Key | Meaning |
|---|---|
| `title` | the page's title |
| `routes` | the route table |
| `client` | the path of the client program (`"client.ol"`), or a list of paths bundled in order; `""` for a server with an API and no page |
| `port` | the port, 7500 by default |
| `bind` | the address to listen on: `127.0.0.1` by default, `"0.0.0.0"` to accept other machines |
| `head` | extra HTML for `<head>`, or a function `(req) => html`, so a content security policy can carry a nonce for each response |
| `headers` | a map of headers added to every response, the static files included |
| `view`, `initial` | render the first page on the server: see [The first paint](#the-first-paint) |
| `not_found` | `(req) => response` for a path no route matches, such as an HTML 404 page |
| `compress` | `false` stops the gzipping of text bodies of a kilobyte or more |
| `drain` | `true` finishes the requests in hand on SIGINT or SIGTERM; `serve` then returns `Ok(())` |
| `drain_ms` | how long a drain waits before it closes what is left, 5000 by default |
| `trust_proxy` | `true` takes `req.remote_addr` from the first entry of `X-Forwarded-For` |
| `log` | `(req, response, ms) => …` writes the access line itself; `()` writes none |
| `hot` | the client functions compiled before the first render: see [The bundle](#the-bundle) |
| `sdk_dir` | the folder the SDK's assets are read from |

Without a `log` option, `OLANG_ACCESS_LOG` sets the level: `all` (the
default), `errors` (400 and up) or `off`.

The assets come from the same SDK that `use web` resolved: `WEB_SDK_DIR`
if it is set, then the folder the project's `olang.lock` names, then the
shelf.

## The browser side

`mount(selector, view_fn, initial)` wires the loop. A first paint the
server rendered with its state is adopted as it stands (the state is
what the page shows, so no render runs at boot) unless the caller's
defaults add keys the server did not render from. Events use
delegation, one set of listeners on the root, dispatching by each
element's `data-action`, so re-rendered markup never re-binds. An
action named `"toggle:7"` fires the registered `"toggle"` handler,
which reads its argument with `action_arg(ev)`; `actions(#{ name:
handler, … })` registers a table of them in one step.

These events fire an action: a click on a button or a link (a link
that carries an action does not follow its `href`, unless it also has
`data-follow`); Enter in a
text box; `change` on a control whose value is the argument (a select,
checkbox, radio, date, number, range, color, or file) but not on a text
box, so leaving the first of two boxes does not submit the form.
`data-on="change enter click"` names the events explicitly. The event
carries `input_type`, and `checked` only for a checkbox or radio.

One event is dispatched at a time. A host call inside a handler that
fires a DOM event synchronously (`dom.focus` → `focusin`, a blur's
`change`, `click()`) queues that event and runs it when the handler
returns, never nested inside it. A host call whose JavaScript throws (a
malformed selector) raises an olang error the handler can `attempt`;
the session goes on either way.

`call(name, payload, k)` posts to the rpc route and hands `k` a
`Result`: the data, or the error. A response that is not in the SDK's
JSON shape (a proxy's HTML page, for example) arrives as `Err(#{ "message": "HTTP 502:
…", "status": 502, "details": [] })`.

A click resolves its action from the
nearest `data-action` ancestor, so styled children of a button still
name it. A click on a form control (input, select, textarea) focuses or
opens it and fires nothing: controls fire on `change`, and text inputs
also on Enter. The `change` that follows an Enter is not dispatched a
second time. A handled event repaints only when the store changed.

Repainting is `apply` (the whole view) or `patch(id, node)`, one
subtree rendered into the element with that id, leaving the rest of
the page and its focused input alone. Use it for a toast, a counter or a
chart.

A state change repaints only when it moves something a view reads.
`watch(keys)` names the top-level state keys the view depends on;
`unwatch(keys)` names keys no view reads: a heartbeat, a presence
ping, a poll's bookkeeping. With neither, every key counts. A handled action is judged
once: a handler that went through `apply` is not painted again, one
that only updated the store is painted once, one that changed nothing
is not painted.

`paint_stats()` reports what repainting has cost since the page
loaded: `repaints`, `skipped` (a change that moved no watched key),
`healed` (a second pass after a `keep` the page could not honor), and
(summed over every pass, with the latest alone under `last`) `view_ms`
in the view function, `serialize_ms` and `patch_ms` inside `dom.patch`,
the `nodes` handed over, and `memo_hits` / `memo_misses`.

Two events carry files: a `"drop"` on any element and a `"paste"` on a
text control deliver `files` as `[#{ "name", "type", "size", "base64" }]`
(the shape `dom.read_file` hands back; a text paste carries `text`
instead). Form-control
state beyond `value` is readable: `dom.checked`, `dom.selection` and
`dom.set_selection` (insert at the cursor), `dom.values` for a
multi-select.

Inside a `call` or `fetch` callback,
`last_timing()` is `#{ "network_ms", "queue_ms" }`: the time from the
send to the response's last byte (from the browser's resource timing),
and the time the reply then waited for the runtime to be free, a
repaint in progress, a handler still running. A timer around the call
would measure the sum of the two. The same two fields arrive on every
`dom.request` response.

`on_error(handler)` hears every handler that fails (`#{ "error",
"output", "trap" }`, after the failed dispatch has ended), so an app can
show the failure on the page. A script on the page can define
`window.olangOnError` for the same purpose.

`configure(#{ "headers": #{ "Authorization": "Bearer " + token } })`
adds a header to every call from then on. An element that
may be absent is a `dom.find(selector)`, which answers `()` on a miss
where `dom.query` raises; `dom.query_all` lists every match.

For an action that destroys something, `btn_confirm(label, action)` arms
on the first click (its label becomes "Confirm …") and fires `action`
on the second within a few seconds; any other click disarms it. The
app registers only the real action. `dom.confirm(message)` opens the
browser's dialog instead.

The page's own state is readable: `dom.active_id()` says what has
focus (a liveness poll re-syncing the store can leave an in-progress
edit alone), `dom.prefers_dark()` says which palette a themed chart
should pick, and `dom.read_file(el, k)` hands a file input's first
file to `k` as `#{ "name", "size", "type", "base64" }`: browser-side
uploads over an ordinary rpc body. The design system's tokens follow
the system scheme and also an explicit `data-theme="light"` or
`"dark"` on `<html>`, so a light and dark switch sets one attribute.

## Forms

Fields are declared once and used three ways:

```olang no-run
let fields = [field("title", "Title", "text", { min: 1, max: 80 })]
form_fields(fields, values, errors)   // the markup, errors shown in place
check(payload, rules(fields))         // validate (the shelf's validate library)
read(payload, fields)                 // narrowed + number-parsed input
```

Run the same rules in the browser, so the person sees a mistake at once,
and on the server, which must not trust the browser.

## The data layer

`open_db(path, migrations)` applies versioned migrations exactly once,
each inside a transaction, and records `schema_version`. To change the
schema, append a migration. `rows`/`one`/`exec`/`insert_row`/
`update_row` keep parameters positional, and `one` (the single-row
query: exported under that name because `row` is the layout helper)
returns Unit for absence. `tx(conn, f)` commits on Ok and rolls back on
Err. `try_rows` and `try_exec` are the same calls as `Result`s, for a
query built from user text, an FTS5 `MATCH` that may not parse, where
failure is an answer rather than a bug.

## The store

The state that `mount` starts from can also say which fields outlive the
page. `@store` takes a prefix and a table of fields, and checks them
while the program loads:

```olang no-run
use web { mount, hydrate }

let SPEC = @store("app", [
    ["mode",  "url",   "list"],
    ["query", "url",   "state: open"],
    ["theme", "local", "system"],
    ["items", "mem",   []]
])
mount("#app", view, hydrate(SPEC))
```

Each field names where it lives: `mem` is ordinary per-load state;
`url` fields are kept in the query string, so a reload or a shared link
opens the same view, and the back button works; `local` fields persist in localStorage under
`<prefix>-<name>` (defaults are stored as absent, so users who never
chose keep following new defaults). `url` and `local` values are always
strings, so parse them where you use them.

Four functions use it: `hydrate(SPEC)` builds the initial state
from the defaults, the URL and the storage; `persist(SPEC, current())`
writes a change back to them; `on_restore(SPEC, handler)` hands the URL
fields to the app when the person goes back or forward; and
`default_of(SPEC, name)` answers a field's default.

A duplicate field, an unknown class, a name that is not an identifier
and a saved default that is not a string are all errors when the program
loads, and they name the `@store` line.

## The first paint

The shell can arrive with the page already on it. `serve` takes
`"view"` (the view function) and `"initial"` (the state it renders: a
value, or a `() => state` function run per request, so every load
shows the data as it stands), renders the view into the mount point on
the server, and places the state beside it in a JSON `<script>` the
mount point names by `data-olang-state`. The browser shows that HTML
before the runtime has downloaded. When `mount` runs, it starts the
store from that state, the server's keys over the caller's defaults,
and the first client render reproduces what is already on screen. No
boot fetch is needed: the data came with the page. What the browser
already holds is the exception: a `url` field `hydrate` read from the
address bar or a `local` field it read from storage keeps the browser's
value even when the server's state carries that key, and where the two
differ the first paint is not adopted: the view repaints once with the
preference the user chose.

```olang no-run
use web { serve, rows }
use lib.pages { home }        // the view, imported by both halves

serve({
    routes: routes,
    client: ["lib/pages.ol", "client.ol"],
    view: home,
    initial: () => { notes: rows(conn, "SELECT * FROM notes ORDER BY id DESC", []),
                        errors: [] }
})
```

Two rules follow. The view is a module both halves import
(`lib/pages.ol` in `otc new --web`), bundled ahead of the client. And
the view runs on a server worker thread, so it must be a pure function
of the state (no cells, no DOM) and the state must be JSON data
(maps, lists, strings, numbers, booleans).

## The bundle

The browser loads one program. `serve` builds it: the SDK's browser
modules spliced ahead of the app's client code, `use` lines and
`share` markers stripped, test blocks removed, macros expanded, and
the result parse-checked at boot, so a client that does not parse stops
the server instead of sending a blank page. `client` may be a list of
paths, bundled in order, so the two halves can share modules.

Each module keeps its own scope in the bundle, as it has when it runs
natively. Every top-level `fn` and `let` a module declares, shared or
not, is renamed to a name only that module has (`meta.rename`), and
every name it imports from another module of the bundle to that
module's name for it, so two modules' like-named functions stay two
(the SDK's `code` element and an app's own `code`), and a module reaches
only what it imports: a name it uses without importing fails in the
browser as it would natively. An import finds its module by the name it
shares, told apart by the `use` path when several modules share it
(`use lib.fields { code }` is lib/fields.ol's, `use web { code }` the
SDK's); one the path cannot tell apart is a bundling error naming both.
A name imported from two modules is the later import's, as natively.
Macros expand before the renaming, so a macro's output is scoped as the
module it lands in. `serve` checks each client module on its own
before splicing (`meta.unresolved`) and prints one `WARNING:` line per
module that uses a name it neither defines nor imports, naming them;
`leaked_names(paths, sources)` answers the same lines for a build
script or a test.
Capitalized names are not reported: a variant constructor arrives with
the import of its enum, which the module's text alone does not show.

The bundle is served two ways. `/app.ol` is the source. `/app.olb` is
the program image: the bundle parsed once on the server and encoded
(`meta.encode`) as bytes the runtime loads without parsing, which the
shell offers through the shim's `data-bin`. Decoding an image costs a
fraction of parsing its source (under a millisecond against 22 ms for
the scaffold app), and the image is smaller than the text. An image
names the olang version that wrote it; a runtime of another version
refuses it and the shim reads the source instead, so a browser
holding a stale runtime still boots. Both revalidate by ETag, so the
HTTP cache is the cross-visit cache.

The image also carries a hot list: the functions the browser's
runtime compiles at declaration instead of at their first call, so the
boot render, the one call of `view` and its actions a page makes
before anything is hot, runs on the VM rather than the tree-walker.
By default the list is every function the app's own client files
declare; `"hot": [names]` names them explicitly, and `"hot": []` sends
no hint.

The WebAssembly runtime is the one the `olang` binary carries
(`runtime.wasm()`), so there is no file to copy, and it always matches
the server. It is served two ways: `/olang.<hash>.wasm`, the
content-addressed URL the shell references (immutable, cached for a
year, a new build is a new URL), and `/olang.wasm`, revalidated by
ETag. Both negotiate `Accept-Encoding`: the brotli or gzip form,
computed once at boot, is served with its `Content-Encoding`. It
is the browser profile, without the `re` module and RSA;
[The wasm build](wasm.md#the-wasm-build) has the sizes. An `olang` built
without the runtime answers its URLs with a 503. The shim yields to the browser between instantiating the
runtime and running the bundle, so the shell paints first, and records
the boot phases in `window.olangBoot`: `fetch_instantiate_ms`,
`session_start_ms`, `total_ms`, and the split of the session start:
`program` ("image" or "source"), `load_ms` (decoding or parsing), and
`run_ms` (the bundle's top level, the first render included). Where a
repaint spends its time is `window.olangProfile`: `start()`, act,
`table()`: every olang function that ran, with its tier and exact
self and total milliseconds (see the tooling chapter's `olang profile`).
The report also carries `repaints`, the number of `rerender` calls
since `start()`, and `refused`, the functions the bytecode tier refused
with the compiler's reason; `window.olangTier()` answers the tier's
report alone (`{ promoted, refused }`) for an app's own diagnostics
page.

## Server push

A handler that has nothing to say yet can park its connection under a
topic, and any thread can later answer every connection held there. A
parked connection costs a socket and no worker, so a hundred tabs can
wait without a hundred workers:

```olang no-run
use web { route, hold, notify, held, json_response }
route("GET", "/api/changes", (req, p) => hold("issues"))
// ... later, from the request that changed something:
notify("issues", json_response(200, changed))   // how many were answered
```

A notified connection is answered once; a client that wants the next
change asks again. `notify_all(response)` answers every topic,
`held(topic)` counts what is parked, and a connection whose client left
is skipped.

For one connection, a handler can return `http.defer()`, a ticket, and a
spawned task answers it later with `http.respond(ticket, response)`.

## Testing

Call `dispatch(routes, request)` in a test to run a request through the
route table without a socket, and open the data layer on `:memory:`.
Under `olang test`, `dispatch` runs each handler on another thread, as
`serve`'s workers do. A handler that captured a [`cell`](stdlib.md#cell-mutable-locations)
therefore fails in its test with "cell escaped its thread", the error
the running server would raise.

To test over a socket, start `serve` in a task and call it with the
`http` client. The SDK's own `tests/live_server.ol` does this for the
page, the assets, the bundle and the rpc calls. Run the SDK's tests with
`olang test frameworks/web-sdk`. Its demo, `demo/`, is a task board with
validation, filters and a chart.
