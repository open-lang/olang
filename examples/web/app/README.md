# tracker

An issue tracker in olang: an SQLite database, a JSON API, and a
spreadsheet-style frontend that runs in the browser as WebAssembly. One
process serves all of it from one port.

```bash
cd examples/web/app
olang main.ol                 # http://127.0.0.1:7317, tracker.db
olang main.ol 8080 my.db      # pick a port and database
TRACKER_TOKEN=s3cret olang main.ol   # writes now need Authorization: Bearer s3cret
```

## The API

| Route | What it does |
|---|---|
| `GET /health` | uptime, database path, issue count |
| `GET /api/issues` | the list, as `{items, total, limit, offset}`; takes `status`, `assignee`, `q` (search), `sort`, `order`, `limit` and `offset` |
| `POST /api/issues` | create an issue; invalid input is a 422 that names each field's problem |
| `GET /api/issues/:id` | one issue, with its comments |
| `PATCH /api/issues/:id` | change some of its fields |
| `DELETE /api/issues/:id` | remove the issue and its comments in one transaction |
| `GET`, `POST /api/issues/:id/comments` | the discussion |
| `GET /api/activity` | every change, newest first |
| `GET /api/stats` | totals by status and assignee, and point quantiles computed with `ods` |
| `GET /api/export.csv` | the issues as CSV |
| `POST /api/admin/backup` | a JSON snapshot into `backups/` |

Every failure has the same shape: `{"error": {"code", "message",
"details?"}}`. That includes a 404, a 405 (which also sets `Allow`), a
401, and a validation 422.

## The server

- Migrations are a list of versions. `db.migrate` runs each one once, in
  order, in a transaction. Version 2 added comments, the events table
  and the indexes without touching version 1.
- `lib/validate.ol` checks enums, lengths and ranges before any SQL
  runs. Column names come from lists in the program, and request values
  reach SQL only as `?` parameters.
- With `TRACKER_TOKEN` set, every request that changes something must
  carry the bearer token. Reads stay open.
- Every request is logged as `[id] METHOD path -> status (ms)`, and
  every change adds a row to `events`.
- A `HEAD` request is answered by the matching `GET` route.
- Text bodies of a kilobyte or more are gzipped when the client accepts
  it. The WebAssembly runtime is the one the `olang` binary carries
  (`runtime.wasm()`), sent in its brotli form.
- Every response carries `X-Content-Type-Options`, `Referrer-Policy` and
  `X-Frame-Options`.
- A handler that raises is caught with `attempt` and answered as a 500
  in the same error shape.
- On SIGINT or SIGTERM the server takes no new connections, finishes the
  requests in hand, and returns from `serve`.

## The frontend

`static/app.ol` is the whole of it. The page searches, filters by status
and sorts by any column through the API. You edit the assignee and the
points in place, click a status or priority to move it on, and click a
title to open a drawer with the comments. The strip at the top shows the
totals and the latest changes.

The rows carry a `data-key`, and the list, the comments and the activity
repaint through `dom.morph`. A sort therefore moves the existing row
elements, and a cell you are editing keeps its focus.

The server sends the frontend as `/app.olb`, the parsed program as
bytes, which the browser loads without parsing. It falls back to
`/app.ol` when the two olang versions differ.

The header links to smaller pages, each one olang program: a canvas
animation (`orbit.ol`), notes kept in local storage (`notes.ol`), a web
worker that counts primes (`primes.ol`), charts and a dashboard over the
tracker's data (`charts.ol`, `board.ol`), and a gallery of plots
(`gallery.ol`).

## Layout

| File | Role |
|---|---|
| `main.ol` | the handlers and the route table |
| `lib/router.ol` | routing, the token check, logging, the error shape, query helpers |
| `lib/store.ol` | migrations, queries, transactions, the events table |
| `lib/validate.ol` | request validation: clean fields, or a list of problems |
| `static/` | the frontend, and `olang-dom.js`, a copy of the web SDK's file |

`tests/apps/tracker_app_test.rs` starts this app on a free port and
checks the API over HTTP.
