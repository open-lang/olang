# ledger

A personal finance app in olang. One process serves a JSON API over
SQLite, the page, and the frontend, which the browser runs as
WebAssembly. The API returns plain rows; the browser half builds frames
from them, groups them, and draws the charts with `viz`. Money is
integer cents everywhere.

```bash
cd examples/web/ledger
olang seed.ol          # optional: three months of demo data
olang main.ol          # http://127.0.0.1:7411, ledger.db
olang main.ol 8080 my.db   # pick a port and database
```

The WebAssembly runtime comes from the `olang` binary itself. If you
build olang from source, `make install` includes it.

Set `LEDGER_TOKEN` to require `Authorization: Bearer <token>` on every
request that changes something. Reads stay open.

## The API

| Method | Path | Notes |
|---|---|---|
| GET | `/api/health` | uptime and row counts |
| GET | `/api/transactions?from=YYYY-MM&to=YYYY-MM` | rows with their category, newest first; the last six months by default |
| POST | `/api/transactions` | `{date, amount_cents, category_id, note?}`; a 422 lists the field problems |
| PATCH | `/api/transactions/:id` | change some of the fields |
| DELETE | `/api/transactions/:id` | returns the removed id |
| GET | `/api/categories` | with a transaction count for each |
| POST | `/api/categories` | `{name, kind: expense\|income}`; a duplicate name is a 422 |
| PATCH | `/api/categories/:id` | `{name}` |
| DELETE | `/api/categories/:id` | a 409 while transactions use it |
| GET | `/api/budgets?from=&to=` | one row for each category and month |
| PUT | `/api/budgets` | `{category_id, month, amount_cents}`; 0 clears the budget |

An error arrives in the body as `{"error": {code, message, details?}}`,
because `dom.fetch_json` hands the browser the body without its status.

## Layout

| File | Role |
|---|---|
| `main.ol` | routes and handlers; the static files are read once at start |
| `lib/router.ol` | routing with `:id` parameters, 404 and 405, the token check, the error shape |
| `lib/store.ol` | migrations and queries, with foreign keys on |
| `lib/validate.ol` | validators that return `Ok(fields)` or `Err([{field, message}])` |
| `lib/format.ol` | money and month helpers |
| `static/ledger.ol` | the frontend: events, frames, charts, budgets, the category manager |
| `static/index.html` | the page |
| `static/olang-dom.js` | a copy of the web SDK's file |
| `seed.ol` | the demo data |

Responses carry the same security headers, compression and program image
as [the tracker's](../app/README.md). The rows that can be edited in
place carry a `data-key` and repaint through `dom.morph`, so the note or
amount you are typing in keeps its focus when a save repaints the list.

`olang test` runs the modules' own tests. `cargo test --test apps
ledger_app` starts the server on an in-memory database and checks the
API.

## Limits

- `dates.today()` is UTC in the browser, so in the evening the default
  date can be one day ahead of yours. Change it in the picker.
- Only the note and the amount can be edited. To change a date or a
  category, delete the transaction and add it again.
- A delete takes two clicks ("×", then "sure?") and has no undo.
- There are no user accounts, and the server listens on 127.0.0.1 only.
