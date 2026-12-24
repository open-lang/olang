//! Coverage for the `db` (SQLite) module: CRUD, parameterized queries,
//! result mapping, error handling, and file persistence across connections.

use olang::{Interpreter, Parser, Value};

fn eval(src: &str) -> Value {
    let parser = Parser::new();
    let program = parser.parse(src).expect("parse");
    let mut interpreter = Interpreter::new();
    interpreter.eval_program(program).expect("eval")
}

#[test]
fn create_insert_and_query_roundtrip() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (id INTEGER, name TEXT)"))
unwrap(db.execute(c, "INSERT INTO t VALUES (?, ?)", [1, "ann"]))
unwrap(db.execute(c, "INSERT INTO t VALUES (?, ?)", [2, "bob"]))
let rows = unwrap(db.query(c, "SELECT name FROM t ORDER BY id"))
unwrap(db.close(c))
len(rows)
"#;
    assert_eq!(eval(src), Value::Integer(2));
}

#[test]
fn rows_map_columns_to_values() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (n INTEGER, f REAL, s TEXT)"))
unwrap(db.execute(c, "INSERT INTO t VALUES (?, ?, ?)", [42, 3.5, "hi"]))
let row = unwrap(db.query_one(c, "SELECT n, f, s FROM t"))
unwrap(db.close(c))
[map_get(row, "n"), map_get(row, "f"), map_get(row, "s")]
"#;
    match eval(src) {
        Value::List(ref items) => {
            assert_eq!(items[0], Value::Integer(42));
            assert_eq!(items[1], Value::Float(3.5));
            assert_eq!(items[2], Value::String("hi".to_string().into()));
        }
        other => panic!("expected list, got {:?}", other),
    }
}

#[test]
fn execute_reports_rows_affected() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (n INTEGER)"))
unwrap(db.execute(c, "INSERT INTO t VALUES (1), (2), (3)"))
let affected = unwrap(db.execute(c, "UPDATE t SET n = n + 10 WHERE n >= 2"))
unwrap(db.close(c))
affected
"#;
    assert_eq!(eval(src), Value::Integer(2));
}

#[test]
fn query_one_returns_unit_when_no_row() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (n INTEGER)"))
let row = unwrap(db.query_one(c, "SELECT n FROM t WHERE n = 999"))
unwrap(db.close(c))
row
"#;
    assert_eq!(eval(src), Value::Unit);
}

#[test]
fn parameters_are_bound_not_interpolated() {
    // A value containing SQL metacharacters must be treated as data
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (name TEXT)"))
unwrap(db.execute(c, "INSERT INTO t VALUES (?)", ["Robert'); DROP TABLE t;--"]))
let rows = unwrap(db.query(c, "SELECT name FROM t WHERE name = ?", ["Robert'); DROP TABLE t;--"]))
let found = len(rows)
// the table still exists and the exact string round-tripped
let total = len(unwrap(db.query(c, "SELECT name FROM t")))
unwrap(db.close(c))
[found, total]
"#;
    match eval(src) {
        Value::List(ref items) => {
            assert_eq!(items[0], Value::Integer(1));
            assert_eq!(items[1], Value::Integer(1));
        }
        other => panic!("expected list, got {:?}", other),
    }
}

#[test]
fn null_maps_to_unit() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (a INTEGER, b TEXT)"))
unwrap(db.execute(c, "INSERT INTO t (a) VALUES (1)"))
let row = unwrap(db.query_one(c, "SELECT a, b FROM t"))
unwrap(db.close(c))
typeof(map_get(row, "b"))
"#;
    assert_eq!(eval(src), Value::String("Unit".to_string().into()));
}

#[test]
fn bad_sql_is_a_recoverable_err() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
let result = match db.query(c, "SELECT * FROM does_not_exist") {
    Ok(_) => "ok",
    Err(e) => "err"
}
unwrap(db.close(c))
result
"#;
    assert_eq!(eval(src), Value::String("err".to_string().into()));
}

#[test]
fn operating_on_a_closed_connection_errs() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.close(c))
match db.query(c, "SELECT 1") {
    Ok(_) => "ok",
    Err(e) => "closed"
}
"#;
    assert_eq!(eval(src), Value::String("closed".to_string().into()));
}

#[test]
fn data_persists_to_a_file_across_connections() {
    let dir = std::env::temp_dir();
    let path = dir.join(format!("olang_db_test_{}.sqlite", std::process::id()));
    let path_str = path.to_string_lossy().replace('\\', "/");
    let _ = std::fs::remove_file(&path);

    // Write with one connection, close it
    let write = format!(
        r#"
let c = unwrap(db.open("{p}"))
unwrap(db.execute(c, "CREATE TABLE t (v TEXT)"))
unwrap(db.execute(c, "INSERT INTO t VALUES (?)", ["persisted"]))
unwrap(db.close(c))
"#,
        p = path_str
    );
    eval(&write);

    // Reopen a fresh connection and read it back
    let read = format!(
        r#"
let c = unwrap(db.open("{p}"))
let row = unwrap(db.query_one(c, "SELECT v FROM t"))
unwrap(db.close(c))
map_get(row, "v")
"#,
        p = path_str
    );
    let result = eval(&read);
    let _ = std::fs::remove_file(&path);

    assert_eq!(result, Value::String("persisted".to_string().into()));
}

// ── pg: PostgreSQL ──────────────────────────────────────────────────
// These need a server: OLANG_TEST_PG_URL names one (a scratch database
// the tests may create and drop tables in), e.g. with
// `docker run -d -e POSTGRES_PASSWORD=test -p 55432:5432 postgres:17`,
// postgres://postgres:test@127.0.0.1:55432/postgres. Unset, each passes
// with a note. Each test keeps to tables of its own.

/// The program with `PG_URL` replaced by the server's URL, run; `None`
/// (and a note) when no server is named.
fn eval_pg(src: &str) -> Option<Value> {
    match std::env::var("OLANG_TEST_PG_URL") {
        Ok(url) if !url.is_empty() => {
            let helpers = "fn err_text(result) = match result { Err(e) => e, _ => \"\" }\n";
            Some(eval(&format!("{helpers}{}", src.replace("PG_URL", &url))))
        }
        _ => {
            eprintln!("note: OLANG_TEST_PG_URL is unset, so this PostgreSQL test did not run");
            None
        }
    }
}

#[test]
fn pg_binds_and_reads_each_type() {
    let src = r#"
let pool = unwrap(pg.connect("PG_URL"))
unwrap(pg.execute(pool, "DROP TABLE IF EXISTS olang_pg_types"))
unwrap(pg.execute(pool, "CREATE TABLE olang_pg_types (a int2, b int4, c int8, d float4, e float8, f bool, g text, h varchar(10), i bytea, j uuid, k jsonb, l json, m timestamptz, n timestamp, o date, p time, q numeric(14,4), r inet, s cidr, t int8[], u text, v numeric)"))
let values = [1, 2, 3, 1.5, 2.25, true, "text", "var", bytes.from_list([0, 255]),
    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", #{ "k": [1, 2], "n": () }, [1, "two"],
    "2026-11-28T09:30:00.25Z", "2026-11-28 09:30:00", "2026-11-28", "09:30:00",
    "-12345.6700", "10.0.0.1", "10.0.0.0/8", [1, 2, 3], (), 0.0001]
assert_eq(unwrap(pg.execute(pool, "INSERT INTO olang_pg_types VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22)", values)), 1)
let row = unwrap(pg.query_one(pool, "SELECT * FROM olang_pg_types"))
assert_eq([row.a, row.b, row.c, row.d, row.e, row.f, row.g, row.h], [1, 2, 3, 1.5, 2.25, true, "text", "var"])
assert_eq(typeof(row.i), "Bytes")
assert_eq(bytes.to_list(row.i), [0, 255])
assert_eq(row.j, "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")
assert_eq(row.k.k, [1, 2])
assert_eq(row.k.n, ())
assert_eq(row.l, [1, "two"])
assert_eq(row.m, "2026-11-28T09:30:00.250Z")
assert_eq(row.n, "2026-11-28T09:30:00")
assert_eq([row.o, row.p, row.q, row.r, row.s], ["2026-11-28", "09:30:00", "-12345.6700", "10.0.0.1", "10.0.0.0/8"])
assert_eq(row.t, [1, 2, 3])
assert_eq(row.u, ())
assert_eq(row.v, "0.0001")
// a String for a JSON parameter is JSON text; a Map is written as JSON
assert_eq(unwrap(pg.query_one(pool, "SELECT $1::jsonb AS a, $2::jsonb AS b", ["[1, 2]", #{ "x": 1 }])).a, [1, 2])
// an Int for an int4 = ANY($1) array
assert_eq(len(unwrap(pg.query(pool, "SELECT b FROM olang_pg_types WHERE b = ANY($1)", [[2, 5]]))), 1)
// a value that does not fit its parameter is an Err naming it
let wrong = pg.execute(pool, "INSERT INTO olang_pg_types (b) VALUES ($1)", ["two"])
assert(is_err(wrong))
assert(str.contains(err_text(wrong), "parameter $1"))
assert(is_err(pg.execute(pool, "INSERT INTO olang_pg_types (a) VALUES ($1)", [70000])))
assert(is_err(pg.execute(pool, "INSERT INTO olang_pg_types (j) VALUES ($1)", ["not a uuid"])))
assert(str.contains(err_text(pg.execute(pool, "INSERT INTO olang_pg_types (b) VALUES ($1)", [])), "takes 1 parameter"))
// NULLs both ways
assert_eq(unwrap(pg.query_one(pool, "SELECT $1::int8 AS x, NULL::text AS y", [()])), #{ "x": (), "y": () })
// a bad statement is an Err, not a raise
let bad = pg.query(pool, "SELEC 1")
assert(str.contains(err_text(bad), "syntax error"))
// a type with no reading is an Err naming it; cast it to read it
assert(str.contains(err_text(pg.query(pool, "SELECT 'a'::tsvector AS t")), "tsvector"))
assert_eq(unwrap(pg.query_one(pool, "SELECT 'a'::tsvector::text AS t")).t, "'a'")
assert_eq(unwrap(pg.query_one(pool, "SELECT count(*) AS n FROM olang_pg_types WHERE false")).n, 0)
assert_eq(pg.query_one(pool, "SELECT 1 WHERE false"), Ok(()))
unwrap(pg.execute(pool, "DROP TABLE olang_pg_types"))
unwrap(pg.close(pool))
assert(is_err(pg.query(pool, "SELECT 1")))
"done"
"#;
    if let Some(answer) = eval_pg(src) {
        assert_eq!(answer, Value::String("done".to_string().into()));
    }
}

#[test]
fn pg_transactions_commit_and_roll_back() {
    let src = r#"
let pool = unwrap(pg.connect("PG_URL"))
unwrap(pg.execute(pool, "DROP TABLE IF EXISTS olang_pg_tx"))
unwrap(pg.execute(pool, "CREATE TABLE olang_pg_tx (n int)"))
let insert = "INSERT INTO olang_pg_tx VALUES ($1)"
assert_eq(pg.transaction(pool, (tx) => { unwrap(pg.execute(tx, insert, [1])); Ok("kept") }), Ok("kept"))
assert_eq(pg.transaction(pool, (tx) => { unwrap(pg.execute(tx, insert, [2])); Err("no") }), Err("no"))
assert(is_err(attempt(() => pg.transaction(pool, (tx) => { unwrap(pg.execute(tx, insert, [3])); unwrap(Err("boom")) }))))
assert_eq(map(unwrap(pg.query(pool, "SELECT n FROM olang_pg_tx ORDER BY n")), (r) => r.n), [1])
// a tx kept past its transaction is over
let kept = unwrap(pg.transaction(pool, (tx) => Ok(tx)))
assert(str.contains(err_text(pg.query(kept, "SELECT 1")), "transaction is over"))
// one connection: what the transaction wrote, it reads before COMMIT
assert_eq(unwrap(pg.transaction(pool, (tx) => {
    unwrap(pg.execute(tx, insert, [4]))
    Ok(unwrap(pg.query_one(tx, "SELECT count(*) AS n FROM olang_pg_tx")).n)
})), 2)
unwrap(pg.execute(pool, "DROP TABLE olang_pg_tx"))
"done"
"#;
    if let Some(answer) = eval_pg(src) {
        assert_eq!(answer, Value::String("done".to_string().into()));
    }
}

#[test]
fn pg_migrate_applies_reruns_and_refuses_a_newer_schema() {
    let src = r#"
let pool = unwrap(pg.connect("PG_URL"))
unwrap(pg.execute(pool, "DROP TABLE IF EXISTS schema_version"))
unwrap(pg.execute(pool, "DROP TABLE IF EXISTS olang_pg_notes"))
let steps = [
    ["CREATE TABLE olang_pg_notes (id BIGSERIAL PRIMARY KEY, title TEXT NOT NULL)"],
    ["ALTER TABLE olang_pg_notes ADD COLUMN done BOOL NOT NULL DEFAULT false"],
]
assert_eq(pg.migrate(pool, steps), Ok(2))
assert_eq(pg.migrate(pool, steps), Ok(2))
assert(str.contains(err_text(pg.migrate(pool, [steps[0]])), "newer than these steps' v1"))
let broken = pg.migrate(pool, steps + [["ALTER TABLE olang_pg_nope ADD COLUMN x int"]])
assert(str.contains(err_text(broken), "migration v3 failed at statement 1 (ALTER TABLE olang_pg_nope"))
assert_eq(unwrap(pg.query_one(pool, "SELECT version FROM schema_version")).version, 2)
unwrap(pg.execute(pool, "DROP TABLE olang_pg_notes"))
unwrap(pg.execute(pool, "DROP TABLE schema_version"))
"done"
"#;
    if let Some(answer) = eval_pg(src) {
        assert_eq!(answer, Value::String("done".to_string().into()));
    }
}

#[test]
fn pg_one_pool_serves_many_tasks() {
    let src = r#"
let pool = unwrap(pg.connect("PG_URL", #{ "max_connections": 2, "statement_timeout_ms": 5000 }))
unwrap(pg.execute(pool, "DROP TABLE IF EXISTS olang_pg_counter"))
unwrap(pg.execute(pool, "CREATE TABLE olang_pg_counter (n int)"))
unwrap(pg.execute(pool, "INSERT INTO olang_pg_counter VALUES (0)"))
let tasks = map(range(0, 8), (i) => spawn {
    unwrap(pg.transaction(pool, (tx) => {
        unwrap(pg.execute(tx, "UPDATE olang_pg_counter SET n = n + 1"))
        Ok(i)
    }))
})
assert_eq(map(tasks, (t) => unwrap(task.join(t))), [0, 1, 2, 3, 4, 5, 6, 7])
assert_eq(unwrap(pg.query_one(pool, "SELECT n FROM olang_pg_counter")).n, 8)
assert_eq(unwrap(pg.query_one(pool, "SHOW statement_timeout")).statement_timeout, "5s")
unwrap(pg.execute(pool, "DROP TABLE olang_pg_counter"))
// a call made wrongly raises; what the server says is an Err
assert(is_err(attempt(() => pg.connect("PG_URL", #{ "max_conections": 2 }))))
assert(str.contains(err_text(pg.connect("postgres://postgres:test@127.0.0.1:1/postgres")), "pg.connect: "))
"done"
"#;
    if let Some(answer) = eval_pg(src) {
        assert_eq!(answer, Value::String("done".to_string().into()));
    }
}

#[test]
fn execute_runs_a_pragma_that_answers_a_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.db");
    let src = format!(
        r#"
let c = unwrap(db.open({:?}))
let wal = db.execute(c, "PRAGMA journal_mode = WAL")
let busy = db.execute(c, "PRAGMA busy_timeout = 50")
let mode = unwrap(db.query_one(c, "PRAGMA journal_mode"))
unwrap(db.close(c))
[show(wal), show(busy), mode.journal_mode]
"#,
        path.display().to_string()
    );
    assert_eq!(eval(&src).to_string(), r#"["Ok(0)", "Ok(0)", "wal"]"#);
}

#[test]
fn execute_runs_a_write_with_returning_to_its_end() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
unwrap(db.execute(c, "CREATE TABLE t (id INTEGER PRIMARY KEY, n TEXT)"))
let added = unwrap(db.execute(c, "INSERT INTO t (n) VALUES (?), (?), (?) RETURNING id", ["a", "b", "c"]))
let none = unwrap(db.execute(c, "DELETE FROM t WHERE id = 99 RETURNING id"))
let left = len(unwrap(db.query(c, "SELECT * FROM t")))
unwrap(db.close(c))
show([added, none, left])
"#;
    assert_eq!(eval(src), Value::String("[3, 0, 3]".to_string().into()));
}

#[test]
fn execute_still_refuses_a_select() {
    let src = r#"
let c = unwrap(db.open(":memory:"))
let got = db.execute(c, "SELECT 1")
unwrap(db.close(c))
is_err(got)
"#;
    assert_eq!(eval(src), Value::Boolean(true));
}
