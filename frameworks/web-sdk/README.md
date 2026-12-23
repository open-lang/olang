# web-sdk

Full-stack web applications in olang: one route table, an API behind
it, and views that render on the server and in the browser. Every
export has a `///` comment, so `:help` and editor hovers answer for it.
The SDK has 85 olang tests, and one of them serves an app on a real
socket.

```bash
otc shelf add frameworks/web-sdk   # once; then from any project:
otc add web
```

A complete server:

```olang
use web { serve, rpc, open_db, rows }

let conn = open_db("todos.db", [["CREATE TABLE todos (id INTEGER PRIMARY KEY, title TEXT)"]])

let routes = [
    rpc("todos.list", (req, p) => rows(conn, "SELECT * FROM todos", []))
]

serve(#{ "title": "todos", "routes": routes, "client": "client.ol" })
```

`serve` runs the JSON API and the frontend: the HTML shell, the design
system (`web.css`), the dom shim, and the client program. The client is
bundled with the SDK's browser modules (`mount`, `apply`, `action`,
`api.call`), so the browser loads one file. Views are plain data,
rendered the same way on the server and in the browser. The demo
(`demo/`) is a task board in two files:

```bash
cd frameworks/web-sdk && olang run demo/server.ol
```

The full chapter is [docs/web-sdk.md](../../docs/web-sdk.md). The
modules:

| Module | Gives you |
|---|---|
| `lib/html.ol` | views as data: `el` and the tags, escaped by default, with `render` and `page` |
| `lib/routes.ol` | `route` and `rpc` make one table, matched with `:params` |
| `lib/server.ol` | `serve`, `dispatch`, the response envelope, query helpers, the client bundler |
| `lib/sql.ol` | migrations, parameterized helpers, `tx` |
| `lib/push.ol` | `hold` and `notify`: a request parked until another thread answers it |
| `lib/forms.ol` | fields declared once, then rendered, validated and read |
| `lib/ui.ol` | components styled by `web.css` |
| `lib/state.ol` | `current` and `update`: the state the views draw from |
| `lib/store.ol` | `hydrate` and `persist`: state kept in the URL and in local storage |
| `lib/view.ol` | `mount`, re-render, `data-action` delegation |
| `lib/api.ol` | `call(name, payload, k)`, the client half of the route table |
