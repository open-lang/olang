//! PostgreSQL client module (`pg`), on the synchronous `postgres` crate.
//!
//! Shaped like `db` so code moves between them: `pg.connect` answers a
//! pool where `db.open` answers a connection, and `execute`, `query`,
//! `query_one`, `transaction` and `migrate` take it the way `db`'s take a
//! connection. Parameters are `$1, $2, ...`, given as a List.
//!
//! # The pool
//!
//! A pool is a native value holding an `Arc` of [`Pool`], so every copy
//! of it (every `http.serve` worker's clone of a handler that captured
//! it) is the same pool. Each call on a pool leases a connection for the
//! length of that one call ([`Lease`]) and hands it back after; a pool
//! opens at most `max_connections`, and a call that finds them all in use
//! waits for one to come back (up to `connect_timeout_ms`).
//!
//! `pg.transaction(pool, f)` leases one connection for the whole of `f`:
//! the `tx` value `f` is given owns that lease ([`TransactionObject`]),
//! so its statements run on one connection inside BEGIN ... COMMIT, while
//! other workers' calls and transactions lease connections of their own.
//!
//! # Values
//!
//! A parameter is encoded by the type the server reports for it when the
//! statement is prepared ([`encode`]): an olang value that does not fit
//! that type is an `Err` naming the parameter, never a guess. Results
//! come in the binary format and are decoded by their column's type
//! ([`decode`]); a type with no reading here is an `Err` naming it.

use crate::ast::Value;
use crate::native::{NativeHandle, NativeObject};
use bytes::BytesMut;
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::{FromSql, IsNull, Kind, ToSql, Type};
use postgres_protocol::types as wire;
use std::any::Any;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Connections a pool opens unless told (`max_connections`).
const DEFAULT_MAX_CONNECTIONS: usize = 8;
/// How long connecting, and waiting for a pooled connection to come
/// free, may take unless told (`connect_timeout_ms`).
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 5000;
/// The session advisory lock `pg.migrate` holds while it migrates, so
/// two processes starting at once do not both apply a version. The
/// ASCII of "olang_mg".
const MIGRATION_LOCK_KEY: i64 = 0x6f6c_616e_675f_6d67;
/// How much of a failing migration statement its error quotes.
const QUOTED_STATEMENT_CHARS: usize = 80;
/// Microseconds from the Unix epoch to PostgreSQL's (2000-01-01).
const POSTGRES_EPOCH_UNIX_MICROS: i64 = 946_684_800_000_000;
/// Days from 0001-01-01 (chrono's day 1) to 2000-01-01.
const POSTGRES_EPOCH_DAYS_FROM_CE: i32 = 730_120;
const MICROS_PER_SECOND: i64 = 1_000_000;
/// The binary numeric's sign words.
const NUMERIC_POSITIVE: u16 = 0x0000;
const NUMERIC_NEGATIVE: u16 = 0x4000;
const NUMERIC_NAN: u16 = 0xC000;
const NUMERIC_POSITIVE_INFINITY: u16 = 0xD000;
const NUMERIC_NEGATIVE_INFINITY: u16 = 0xF000;
/// A binary numeric's digits are base 10000: four decimal digits each.
const NUMERIC_DIGIT_WIDTH: usize = 4;
/// jsonb's binary form is a version byte, then the JSON text.
const JSONB_VERSION: u8 = 1;

// ── the module ──────────────────────────────────────────────────────

/// Creates the pg module. The arity registered is the fewest arguments a
/// call takes; params and options are read when they are there.
pub fn create_pg_module() -> Value {
    let mut module = crate::ast::ValueMap::default();
    for (name, arity) in [
        ("connect", 1),
        ("execute", 2),
        ("query", 2),
        ("query_one", 2),
        ("transaction", 2),
        ("migrate", 2),
        ("close", 1),
    ] {
        module.insert(
            name.to_string(),
            Value::Builtin(crate::ast::BuiltinFunction {
                name: format!("pg.{}", name),
                arity,
            }),
        );
    }
    Value::Struct {
        type_name: "Module".into(),
        fields: Arc::new(module).into(),
    }
}

/// Dispatcher for `pg` functions. A misused call (a wrong argument, an
/// unknown option) raises; what the server or the network says is an
/// `Err` value.
pub fn call_pg_function(name: &str, args: Vec<Value>) -> Result<Value, Box<dyn std::error::Error>> {
    match name {
        "connect" => connect(args),
        "execute" => run_statement("execute", args, Answer::RowsChanged),
        "query" => run_statement("query", args, Answer::Rows),
        "query_one" => run_statement("query_one", args, Answer::FirstRow),
        "migrate" => migrate(args),
        "close" => close(args),
        // Reached only when no interpreter intercepted the call.
        "transaction" => {
            Err("pg.transaction calls your function, which only the interpreter can do".into())
        }
        _ => Err(format!("Unknown pg function: {}", name).into()),
    }
}

fn ok(value: Value) -> Value {
    Value::Ok(Box::new(value))
}

fn failure(function: &str, message: impl std::fmt::Display) -> Value {
    Value::Err(Box::new(string(format!("pg.{function}: {message}"))))
}

fn string(text: impl Into<String>) -> Value {
    Value::String(Arc::new(text.into()))
}

/// What the server said, in its own words: the message, its detail when
/// it gave one, and the SQLSTATE code. Anything else (a refused
/// connection, a closed socket) with every cause it wraps.
fn describe(error: &postgres::Error) -> String {
    if let Some(server) = error.as_db_error() {
        let mut text = server.message().to_string();
        if let Some(detail) = server.detail() {
            text.push_str(&format!(" ({detail})"));
        }
        text.push_str(&format!(" [SQLSTATE {}]", server.code().code()));
        return text;
    }
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let said = cause.to_string();
        if !said.is_empty() && !text.contains(&said) {
            text.push_str(": ");
            text.push_str(&said);
        }
        source = cause.source();
    }
    text
}

// ── the pool ────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum TlsMode {
    Disable,
    Require,
}

struct PoolSettings {
    config: postgres::Config,
    tls: TlsMode,
    statement_timeout_ms: Option<u64>,
    max_connections: usize,
    connect_timeout: Duration,
}

struct PoolState {
    idle: Vec<postgres::Client>,
    /// Connections open now: idle ones and leased ones.
    open: usize,
    closed: bool,
}

struct Pool {
    settings: PoolSettings,
    state: Mutex<PoolState>,
    /// Signalled when a connection comes back, or a slot frees.
    returned: Condvar,
}

impl Pool {
    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open_connection(&self) -> Result<postgres::Client, String> {
        let settings = &self.settings;
        let mut client = match settings.tls {
            TlsMode::Disable => settings.config.connect(postgres::NoTls),
            TlsMode::Require => settings.config.connect(tls::Connector::new()?),
        }
        .map_err(|e| describe(&e))?;
        if let Some(ms) = settings.statement_timeout_ms {
            client
                .batch_execute(&format!("SET statement_timeout = {ms}"))
                .map_err(|e| describe(&e))?;
        }
        Ok(client)
    }

    /// A connection for one call or one transaction: an idle one, a new
    /// one while fewer than `max_connections` are open, else the next
    /// one handed back, waiting up to `connect_timeout`.
    fn lease(self: &Arc<Self>) -> Result<Lease, String> {
        let deadline = Instant::now() + self.settings.connect_timeout;
        let mut state = self.lock();
        loop {
            if state.closed {
                return Err("the pool is closed".to_string());
            }
            if let Some(client) = state.idle.pop() {
                if client.is_closed() {
                    state.open -= 1;
                    drop(state);
                    drop(client);
                    state = self.lock();
                    continue;
                }
                return Ok(Lease::new(self, client));
            }
            if state.open < self.settings.max_connections {
                state.open += 1;
                drop(state);
                return match self.open_connection() {
                    Ok(client) => Ok(Lease::new(self, client)),
                    Err(message) => {
                        self.lock().open -= 1;
                        self.returned.notify_one();
                        Err(message)
                    }
                };
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "no connection came free within {} ms (all {} are in use)",
                    self.settings.connect_timeout.as_millis(),
                    self.settings.max_connections
                ));
            }
            state = self
                .returned
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn give_back(&self, client: postgres::Client) {
        let mut state = self.lock();
        if state.closed || client.is_closed() {
            state.open -= 1;
            drop(state);
            // Closed outside the lock: a client's drop ends its runtime.
            drop(client);
        } else {
            state.idle.push(client);
            drop(state);
        }
        self.returned.notify_one();
    }

    fn close(&self) {
        let idle = {
            let mut state = self.lock();
            state.closed = true;
            state.open -= state.idle.len();
            std::mem::take(&mut state.idle)
        };
        drop(idle);
        self.returned.notify_all();
    }
}

/// A connection taken from a pool, handed back when dropped.
struct Lease {
    pool: Arc<Pool>,
    client: Option<postgres::Client>,
}

impl Lease {
    fn new(pool: &Arc<Pool>, client: postgres::Client) -> Lease {
        Lease {
            pool: pool.clone(),
            client: Some(client),
        }
    }

    fn client(&mut self) -> &mut postgres::Client {
        self.client
            .as_mut()
            .expect("a lease holds its client until dropped")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            self.pool.give_back(client);
        }
    }
}

// ── the values a program holds ──────────────────────────────────────

/// `pg.connect`'s answer.
struct PoolObject {
    pool: Arc<Pool>,
}

impl std::fmt::Debug for PoolObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<pg pool>")
    }
}

impl NativeObject for PoolObject {
    fn module(&self) -> &'static str {
        "pg"
    }
    fn type_name(&self) -> &'static str {
        "PgPool"
    }
    fn display(&self) -> String {
        "<pg pool>".to_string()
    }
    fn native_eq(&self, other: &dyn NativeObject) -> bool {
        other
            .as_any()
            .downcast_ref::<PoolObject>()
            .is_some_and(|o| Arc::ptr_eq(&o.pool, &self.pool))
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The `tx` a `pg.transaction` function is given: the connection it
/// leased, until the transaction ends.
struct TransactionObject {
    lease: Mutex<Option<Lease>>,
}

impl std::fmt::Debug for TransactionObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<pg transaction>")
    }
}

impl NativeObject for TransactionObject {
    fn module(&self) -> &'static str {
        "pg"
    }
    fn type_name(&self) -> &'static str {
        "PgTransaction"
    }
    fn display(&self) -> String {
        "<pg transaction>".to_string()
    }
    fn native_eq(&self, other: &dyn NativeObject) -> bool {
        other
            .as_any()
            .downcast_ref::<TransactionObject>()
            .is_some_and(|o| std::ptr::eq(o, self))
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

enum Handle<'a> {
    Pool(&'a Arc<Pool>),
    Transaction(&'a TransactionObject),
}

fn handle_of<'a>(function: &str, value: &'a Value) -> Result<Handle<'a>, String> {
    if let Value::Native(native) = value {
        let object = native.0.as_any();
        if let Some(pool) = object.downcast_ref::<PoolObject>() {
            return Ok(Handle::Pool(&pool.pool));
        }
        if let Some(transaction) = object.downcast_ref::<TransactionObject>() {
            return Ok(Handle::Transaction(transaction));
        }
    }
    Err(format!(
        "pg.{function}: expected a pool (from pg.connect) or a transaction, got {}",
        value.type_name()
    ))
}

fn pool_of<'a>(function: &str, value: &'a Value) -> Result<&'a Arc<Pool>, String> {
    match handle_of(function, value)? {
        Handle::Pool(pool) => Ok(pool),
        Handle::Transaction(_) => Err(format!(
            "pg.{function}: expected a pool (from pg.connect), got a transaction"
        )),
    }
}

/// Run `work` on the handle's connection: a lease for this call on a
/// pool, the transaction's own connection on a `tx`. `Err(text)` when
/// none could be had (the pool closed or busy, the transaction over).
fn with_client<R>(
    handle: Handle<'_>,
    work: impl FnOnce(&mut postgres::Client) -> R,
) -> Result<R, String> {
    match handle {
        Handle::Pool(pool) => {
            let mut lease = pool.lease()?;
            Ok(work(lease.client()))
        }
        Handle::Transaction(transaction) => {
            let mut lease = transaction.lease.lock().unwrap_or_else(|e| e.into_inner());
            match lease.as_mut() {
                Some(lease) => Ok(work(lease.client())),
                None => Err("the transaction is over".to_string()),
            }
        }
    }
}

// ── connect, close ──────────────────────────────────────────────────

fn positive_integer(key: &str, value: &Value) -> Result<u64, String> {
    match value {
        Value::Integer(n) if *n > 0 => Ok(*n as u64),
        other => Err(format!(
            "pg.connect: \"{key}\" must be a positive Int, got {other}"
        )),
    }
}

/// pg.connect(url[, options]) -> Result<PgPool>. The URL is libpq's
/// (`postgres://user:password@host:port/database?...`). One connection is
/// opened at once, so a wrong password or an unreachable server is this
/// call's `Err`.
fn connect(args: Vec<Value>) -> Result<Value, Box<dyn std::error::Error>> {
    if args.is_empty() || args.len() > 2 {
        return Err(format!(
            "pg.connect expects a URL and an optional options map, got {} arguments",
            args.len()
        )
        .into());
    }
    let url = match &args[0] {
        Value::String(url) => url.to_string(),
        other => {
            return Err(format!(
                "pg.connect: the URL must be a String, got {}",
                other.type_name()
            )
            .into());
        }
    };
    let config: postgres::Config = match url.parse() {
        Ok(config) => config,
        Err(e) => return Ok(failure("connect", describe(&e))),
    };
    let mut max_connections = DEFAULT_MAX_CONNECTIONS;
    let mut connect_timeout_ms = DEFAULT_CONNECT_TIMEOUT_MS;
    let mut statement_timeout_ms = None;
    // Unless told, as the URL says (`sslmode=require`), else plain.
    let mut tls = match config.get_ssl_mode() {
        postgres::config::SslMode::Require => TlsMode::Require,
        _ => TlsMode::Disable,
    };
    if let Some(options) = args
        .get(1)
        .filter(|options| !matches!(options, Value::Unit))
    {
        let options = options.as_options();
        let entries = match options.as_ref() {
            Value::Map(entries) => entries,
            other => {
                return Err(format!(
                    "pg.connect: options must be a map (#{{ \"max_connections\": 8 }}), got {}",
                    other.type_name()
                )
                .into());
            }
        };
        for (key, value) in entries.iter() {
            match key.as_str() {
                "max_connections" => max_connections = positive_integer(key, value)? as usize,
                "connect_timeout_ms" => connect_timeout_ms = positive_integer(key, value)?,
                "statement_timeout_ms" => {
                    statement_timeout_ms = match value {
                        Value::Unit => None,
                        other => Some(positive_integer(key, other)?),
                    }
                }
                "tls" => {
                    tls = match value {
                        Value::String(mode) if mode.as_str() == "disable" => TlsMode::Disable,
                        Value::String(mode) if mode.as_str() == "require" => TlsMode::Require,
                        other => {
                            return Err(format!(
                                "pg.connect: \"tls\" is \"disable\" or \"require\", got {other}"
                            )
                            .into());
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "pg.connect: unknown option \"{other}\" — the options are \"max_connections\", \"connect_timeout_ms\", \"statement_timeout_ms\" and \"tls\""
                    )
                    .into());
                }
            }
        }
    }
    let mut config = config;
    let connect_timeout = Duration::from_millis(connect_timeout_ms);
    config.connect_timeout(connect_timeout);
    config.ssl_mode(match tls {
        TlsMode::Disable => postgres::config::SslMode::Disable,
        TlsMode::Require => postgres::config::SslMode::Require,
    });
    let pool = Arc::new(Pool {
        settings: PoolSettings {
            config,
            tls,
            statement_timeout_ms,
            max_connections,
            connect_timeout,
        },
        state: Mutex::new(PoolState {
            idle: Vec::new(),
            open: 0,
            closed: false,
        }),
        returned: Condvar::new(),
    });
    // The first connection, made now: a bad URL, password or host is an
    // Err here, not at the first query.
    match pool.lease() {
        Ok(lease) => drop(lease),
        Err(message) => return Ok(failure("connect", message)),
    }
    Ok(ok(Value::Native(NativeHandle::new(PoolObject { pool }))))
}

/// pg.close(pool): close its idle connections now; the leased ones close
/// as they come back, and every later call on it is an `Err`.
fn close(args: Vec<Value>) -> Result<Value, Box<dyn std::error::Error>> {
    if args.len() != 1 {
        return Err(format!("pg.close expects 1 argument (a pool), got {}", args.len()).into());
    }
    pool_of("close", &args[0])?.close();
    Ok(ok(Value::Unit))
}

// ── statements ──────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum Answer {
    RowsChanged,
    Rows,
    FirstRow,
}

/// `(handle, sql[, params])`, the arguments every statement takes.
fn statement_arguments<'a>(
    function: &str,
    args: &'a [Value],
) -> Result<(Handle<'a>, String, Vec<Value>), String> {
    if args.len() < 2 || args.len() > 3 {
        return Err(format!(
            "pg.{function} expects (handle, sql) or (handle, sql, params), got {} arguments",
            args.len()
        ));
    }
    let handle = handle_of(function, &args[0])?;
    let sql = match &args[1] {
        Value::String(sql) => sql.to_string(),
        other => {
            return Err(format!(
                "pg.{function}: sql must be a String, got {}",
                other.type_name()
            ));
        }
    };
    let params = match args.get(2) {
        None | Some(Value::Unit) => Vec::new(),
        Some(Value::List(items)) => items.iter().cloned().collect(),
        Some(other) => {
            return Err(format!(
                "pg.{function}: params must be a List, got {}",
                other.type_name()
            ));
        }
    };
    Ok((handle, sql, params))
}

fn run_statement(
    function: &str,
    args: Vec<Value>,
    answer: Answer,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (handle, sql, params) = statement_arguments(function, &args)?;
    let outcome = with_client(handle, |client| run_on(client, &sql, &params, answer));
    Ok(match outcome {
        Ok(Ok(value)) => ok(value),
        Ok(Err(message)) | Err(message) => failure(function, message),
    })
}

/// Prepare, bind and run one statement, answering as `answer` asks.
fn run_on(
    client: &mut postgres::Client,
    sql: &str,
    params: &[Value],
    answer: Answer,
) -> Result<Value, String> {
    let statement = client.prepare(sql).map_err(|e| describe(&e))?;
    let types = statement.params();
    if types.len() != params.len() {
        return Err(format!(
            "the statement takes {} parameter{}, got {}",
            types.len(),
            if types.len() == 1 { "" } else { "s" },
            params.len()
        ));
    }
    let mut encoded = Vec::with_capacity(params.len());
    for (index, (value, ty)) in params.iter().zip(types).enumerate() {
        let mut buffer = BytesMut::new();
        let is_null = encode(value, ty, &mut buffer)
            .map_err(|message| format!("parameter ${}: {message}", index + 1))?;
        encoded.push(Encoded(match is_null {
            IsNull::Yes => None,
            IsNull::No => Some(buffer),
        }));
    }
    let bound: Vec<&(dyn ToSql + Sync)> =
        encoded.iter().map(|e| e as &(dyn ToSql + Sync)).collect();
    match answer {
        Answer::RowsChanged => client
            .execute(&statement, &bound)
            .map(|count| Value::Integer(count as i64))
            .map_err(|e| describe(&e)),
        Answer::Rows => {
            let rows = client.query(&statement, &bound).map_err(|e| describe(&e))?;
            let maps = rows.iter().map(row_map).collect::<Result<Vec<_>, _>>()?;
            Ok(Value::List(Arc::new(maps)))
        }
        Answer::FirstRow => {
            let rows = client.query(&statement, &bound).map_err(|e| describe(&e))?;
            match rows.first() {
                Some(row) => row_map(row),
                None => Ok(Value::Unit),
            }
        }
    }
}

/// A parameter already in its binary form ([`encode`] chose it by the
/// server's type for it).
#[derive(Debug)]
struct Encoded(Option<BytesMut>);

impl ToSql for Encoded {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match &self.0 {
            None => Ok(IsNull::Yes),
            Some(bytes) => {
                out.extend_from_slice(bytes);
                Ok(IsNull::No)
            }
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    postgres::types::to_sql_checked!();
}

/// A column's raw binary value and its type, decoded by [`decode`]
/// (outside `FromSql`, so a failure can name the column).
struct Cell {
    ty: Type,
    raw: Option<Vec<u8>>,
}

impl<'a> FromSql<'a> for Cell {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Cell {
            ty: ty.clone(),
            raw: Some(raw.to_vec()),
        })
    }

    fn from_sql_null(ty: &Type) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Cell {
            ty: ty.clone(),
            raw: None,
        })
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

fn row_map(row: &postgres::Row) -> Result<Value, String> {
    let mut map = crate::ast::ValueMap::default();
    for (index, column) in row.columns().iter().enumerate() {
        let cell: Cell = row.try_get(index).map_err(|e| describe(&e))?;
        let value = match &cell.raw {
            None => Value::Unit,
            Some(raw) => decode(&cell.ty, raw)
                .map_err(|message| format!("column \"{}\": {message}", column.name()))?,
        };
        map.insert(column.name().to_string(), value);
    }
    Ok(Value::Map(Arc::new(map)))
}

// ── olang values to the server's binary forms ───────────────────────

/// Types whose binary form is their text.
fn is_textual(ty: &Type) -> bool {
    matches!(
        *ty,
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN
    ) || matches!(ty.kind(), Kind::Enum(_))
        || ty.name() == "citext"
}

fn mismatch(ty: &Type, value: &Value) -> String {
    format!(
        "a {} cannot be bound to a parameter of type {} (cast in the SQL, as $n::{}, or convert the value)",
        value.type_name(),
        ty.name(),
        ty.name()
    )
}

/// Write `value` in the binary form of `ty`.
fn encode(value: &Value, ty: &Type, out: &mut BytesMut) -> Result<IsNull, String> {
    if matches!(value, Value::Unit) {
        return Ok(IsNull::Yes);
    }
    if let Kind::Domain(base) = ty.kind() {
        return encode(value, base, out);
    }
    if let Kind::Array(member) = ty.kind() {
        return encode_array(value, ty, member, out);
    }
    match (value, ty) {
        (Value::Boolean(b), &Type::BOOL) => wire::bool_to_sql(*b, out),
        (Value::Integer(n), &Type::INT2) => wire::int2_to_sql(
            i16::try_from(*n).map_err(|_| format!("{n} does not fit int2"))?,
            out,
        ),
        (Value::Integer(n), &Type::INT4) => wire::int4_to_sql(
            i32::try_from(*n).map_err(|_| format!("{n} does not fit int4"))?,
            out,
        ),
        (Value::Integer(n), &Type::INT8) => wire::int8_to_sql(*n, out),
        (Value::Integer(n), &Type::OID) => wire::oid_to_sql(
            u32::try_from(*n).map_err(|_| format!("{n} does not fit oid"))?,
            out,
        ),
        (Value::Integer(n), &Type::FLOAT4) => wire::float4_to_sql(*n as f32, out),
        (Value::Integer(n), &Type::FLOAT8) => wire::float8_to_sql(*n as f64, out),
        (Value::Float(f), &Type::FLOAT4) => wire::float4_to_sql(*f as f32, out),
        (Value::Float(f), &Type::FLOAT8) => wire::float8_to_sql(*f, out),
        (Value::Integer(n), &Type::NUMERIC) => encode_numeric(&n.to_string(), out)?,
        (Value::Float(f), &Type::NUMERIC) => encode_numeric(&float_text(*f), out)?,
        (Value::String(text), &Type::NUMERIC) => encode_numeric(text.trim(), out)?,
        (Value::String(text), &Type::UUID) => wire::uuid_to_sql(parse_uuid(text)?, out),
        (Value::String(text), &Type::JSON) => {
            crate::stdlib::json::read_json_text(text, true)
                .map_err(|e| format!("the String is not JSON text: {e}"))?;
            out.extend_from_slice(text.as_bytes());
        }
        (Value::String(text), &Type::JSONB) => {
            crate::stdlib::json::read_json_text(text, true)
                .map_err(|e| format!("the String is not JSON text: {e}"))?;
            out.extend_from_slice(&[JSONB_VERSION]);
            out.extend_from_slice(text.as_bytes());
        }
        (Value::String(text), &Type::TIMESTAMPTZ) => {
            wire::timestamp_to_sql(parse_timestamptz(text)?, out)
        }
        (Value::String(text), &Type::TIMESTAMP) => {
            wire::timestamp_to_sql(parse_timestamp(text)?, out)
        }
        (Value::String(text), &Type::DATE) => wire::date_to_sql(parse_date(text)?, out),
        (Value::String(text), &Type::TIME) => wire::time_to_sql(parse_time(text)?, out),
        (Value::String(text), &Type::INET | &Type::CIDR) => {
            let (address, netmask) = parse_inet(text)?;
            wire::inet_to_sql(address, netmask, out);
        }
        (Value::String(text), &Type::CHAR) => match text.as_bytes() {
            [byte] => wire::char_to_sql(*byte as i8, out),
            _ => return Err(format!("\"char\" holds one byte, got {:?}", text.as_str())),
        },
        (Value::String(text), ty) if is_textual(ty) => wire::text_to_sql(text, out),
        (Value::List(_) | Value::Tuple(_) | Value::Map(_) | Value::Struct { .. }, &Type::JSON) => {
            out.extend_from_slice(json_text(value)?.as_bytes());
        }
        (Value::List(_) | Value::Tuple(_) | Value::Map(_) | Value::Struct { .. }, &Type::JSONB) => {
            out.extend_from_slice(&[JSONB_VERSION]);
            out.extend_from_slice(json_text(value)?.as_bytes());
        }
        (Value::Integer(_) | Value::Float(_) | Value::Boolean(_), &Type::JSON | &Type::JSONB) => {
            if *ty == Type::JSONB {
                out.extend_from_slice(&[JSONB_VERSION]);
            }
            out.extend_from_slice(json_text(value)?.as_bytes());
        }
        (Value::Native(_), &Type::BYTEA) => match crate::stdlib::bytes::bytes_of(value) {
            Ok(bytes) => wire::bytea_to_sql(bytes, out),
            Err(_) => return Err(mismatch(ty, value)),
        },
        _ => return Err(mismatch(ty, value)),
    }
    Ok(IsNull::No)
}

fn json_text(value: &Value) -> Result<String, String> {
    crate::stdlib::json::olang_value_to_json(value)
        .map(|json| json.to_string())
        .map_err(|e| format!("cannot write it as JSON: {e}"))
}

/// A Float as numeric text: Rust's shortest exact form, which has no
/// exponent; NaN and the infinities as numeric spells them.
fn float_text(f: f64) -> String {
    if f.is_nan() {
        "NaN".to_string()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
    } else {
        format!("{f}")
    }
}

/// A one-dimensional array of `member` from a List.
fn encode_array(
    value: &Value,
    ty: &Type,
    member: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, String> {
    let items = match value {
        Value::List(items) => items,
        other => return Err(mismatch(ty, other)),
    };
    let dimension = wire::ArrayDimension {
        len: i32::try_from(items.len()).map_err(|_| "the List is too long for an array")?,
        lower_bound: 1,
    };
    let mut item_error = None;
    let written = wire::array_to_sql(
        [dimension],
        member.oid(),
        items.iter().enumerate(),
        |(index, item), buffer| match encode(item, member, buffer) {
            Ok(IsNull::Yes) => Ok(postgres_protocol::IsNull::Yes),
            Ok(IsNull::No) => Ok(postgres_protocol::IsNull::No),
            Err(message) => {
                let text = format!("item {index}: {message}");
                item_error = Some(text.clone());
                Err(text.into())
            }
        },
        out,
    );
    match (written, item_error) {
        (Ok(()), _) => Ok(IsNull::No),
        (Err(_), Some(message)) => Err(message),
        (Err(e), None) => Err(e.to_string()),
    }
}

/// numeric's binary form from decimal text (`-12.3400`, `NaN`,
/// `Infinity`): base-10000 digits, the weight of the first, the sign, and
/// the scale (digits after the point) as written.
fn encode_numeric(text: &str, out: &mut BytesMut) -> Result<(), String> {
    let header = |out: &mut BytesMut, count: i16, weight: i16, sign: u16, scale: u16| {
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&weight.to_be_bytes());
        out.extend_from_slice(&sign.to_be_bytes());
        out.extend_from_slice(&scale.to_be_bytes());
    };
    let special = match text {
        "NaN" => Some(NUMERIC_NAN),
        "Infinity" | "+Infinity" => Some(NUMERIC_POSITIVE_INFINITY),
        "-Infinity" => Some(NUMERIC_NEGATIVE_INFINITY),
        _ => None,
    };
    if let Some(sign) = special {
        header(out, 0, 0, sign, 0);
        return Ok(());
    }
    let not_a_number = || format!("{text:?} is not a decimal number");
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (NUMERIC_NEGATIVE, rest),
        None => (NUMERIC_POSITIVE, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(not_a_number());
    }
    let scale = u16::try_from(fraction.len()).map_err(|_| not_a_number())?;
    // Pad the whole part on the left and the fraction on the right to
    // whole base-10000 digits.
    let whole_padding =
        (NUMERIC_DIGIT_WIDTH - whole.len() % NUMERIC_DIGIT_WIDTH) % NUMERIC_DIGIT_WIDTH;
    let fraction_padding =
        (NUMERIC_DIGIT_WIDTH - fraction.len() % NUMERIC_DIGIT_WIDTH) % NUMERIC_DIGIT_WIDTH;
    let decimal: String =
        "0".repeat(whole_padding) + whole + fraction + &"0".repeat(fraction_padding);
    let whole_digits = (whole.len() + whole_padding) / NUMERIC_DIGIT_WIDTH;
    let mut digits: Vec<i16> = decimal
        .as_bytes()
        .chunks(NUMERIC_DIGIT_WIDTH)
        .map(|chunk| std::str::from_utf8(chunk).unwrap().parse::<i16>().unwrap())
        .collect();
    let mut weight = whole_digits as i32 - 1;
    let leading_zeros = digits.iter().take_while(|d| **d == 0).count();
    digits.drain(..leading_zeros);
    weight -= leading_zeros as i32;
    while digits.last() == Some(&0) {
        digits.pop();
    }
    if digits.is_empty() {
        weight = 0;
    }
    let count = i16::try_from(digits.len()).map_err(|_| not_a_number())?;
    let weight = i16::try_from(weight).map_err(|_| not_a_number())?;
    let sign = if digits.is_empty() {
        NUMERIC_POSITIVE
    } else {
        sign
    };
    header(out, count, weight, sign, scale);
    for digit in digits {
        out.extend_from_slice(&digit.to_be_bytes());
    }
    Ok(())
}

fn parse_uuid(text: &str) -> Result<[u8; 16], String> {
    let hex_digits: String = text
        .trim_start_matches('{')
        .trim_end_matches('}')
        .chars()
        .filter(|c| *c != '-')
        .collect();
    let mut out = [0u8; 16];
    match hex::decode_to_slice(&hex_digits, &mut out) {
        Ok(()) => Ok(out),
        Err(_) => Err(format!("{text:?} is not a UUID")),
    }
}

fn micros_since_postgres_epoch(unix_micros: i64) -> i64 {
    unix_micros - POSTGRES_EPOCH_UNIX_MICROS
}

/// ISO-8601 with an offset (`2026-11-28T09:30:00Z`, `... 09:30:00+01:00`);
/// a time with no offset is UTC.
fn parse_timestamptz(text: &str) -> Result<i64, String> {
    match text {
        "infinity" => return Ok(i64::MAX),
        "-infinity" => return Ok(i64::MIN),
        _ => {}
    }
    let normalized = text.trim().replacen(' ', "T", 1);
    if let Ok(moment) = chrono::DateTime::parse_from_rfc3339(&normalized) {
        return Ok(micros_since_postgres_epoch(moment.timestamp_micros()));
    }
    if let Ok(moment) = chrono::DateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f%#z") {
        return Ok(micros_since_postgres_epoch(moment.timestamp_micros()));
    }
    parse_timestamp(text)
        .map_err(|_| format!("{text:?} is not an ISO-8601 timestamp (2026-11-28T09:30:00Z)"))
}

/// ISO-8601 with no offset (`2026-11-28T09:30:00`, a space for the `T`).
fn parse_timestamp(text: &str) -> Result<i64, String> {
    match text {
        "infinity" => return Ok(i64::MAX),
        "-infinity" => return Ok(i64::MIN),
        _ => {}
    }
    let normalized = text.trim().replacen(' ', "T", 1);
    chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f")
        .map(|moment| micros_since_postgres_epoch(moment.and_utc().timestamp_micros()))
        .map_err(|_| format!("{text:?} is not an ISO-8601 timestamp (2026-11-28T09:30:00)"))
}

fn parse_date(text: &str) -> Result<i32, String> {
    use chrono::Datelike;
    chrono::NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        .map(|date| date.num_days_from_ce() - POSTGRES_EPOCH_DAYS_FROM_CE)
        .map_err(|_| format!("{text:?} is not an ISO-8601 date (2026-11-28)"))
}

fn parse_time(text: &str) -> Result<i64, String> {
    use chrono::Timelike;
    chrono::NaiveTime::parse_from_str(text.trim(), "%H:%M:%S%.f")
        .map(|time| {
            time.num_seconds_from_midnight() as i64 * MICROS_PER_SECOND
                + (time.nanosecond() / 1000) as i64
        })
        .map_err(|_| format!("{text:?} is not a time of day (09:30:00)"))
}

/// `10.0.0.1`, `10.0.0.0/8`, `::1`, `fe80::/10`.
fn parse_inet(text: &str) -> Result<(std::net::IpAddr, u8), String> {
    let bad = || format!("{text:?} is not an IP address or network");
    let (address, netmask) = match text.trim().split_once('/') {
        Some((address, bits)) => (address, Some(bits.parse::<u8>().map_err(|_| bad())?)),
        None => (text.trim(), None),
    };
    let address: std::net::IpAddr = address.parse().map_err(|_| bad())?;
    let full = if address.is_ipv4() { 32 } else { 128 };
    let netmask = netmask.unwrap_or(full);
    if netmask > full {
        return Err(bad());
    }
    Ok((address, netmask))
}

// ── the server's binary forms to olang values ───────────────────────

type DecodeError = Box<dyn std::error::Error + Sync + Send>;

/// Read a non-NULL value of type `ty`.
fn decode(ty: &Type, raw: &[u8]) -> Result<Value, String> {
    decode_value(ty, raw).map_err(|e| e.to_string())
}

fn decode_value(ty: &Type, raw: &[u8]) -> Result<Value, DecodeError> {
    if let Kind::Domain(base) = ty.kind() {
        return decode_value(base, raw);
    }
    if let Kind::Array(member) = ty.kind() {
        return decode_array(member, raw);
    }
    Ok(match *ty {
        Type::VOID => Value::Unit,
        Type::BOOL => Value::Boolean(wire::bool_from_sql(raw)?),
        Type::INT2 => Value::Integer(wire::int2_from_sql(raw)? as i64),
        Type::INT4 => Value::Integer(wire::int4_from_sql(raw)? as i64),
        Type::INT8 => Value::Integer(wire::int8_from_sql(raw)?),
        Type::OID => Value::Integer(wire::oid_from_sql(raw)? as i64),
        Type::FLOAT4 => Value::Float(wire::float4_from_sql(raw)? as f64),
        Type::FLOAT8 => Value::Float(wire::float8_from_sql(raw)?),
        Type::BYTEA => crate::stdlib::bytes::to_value(wire::bytea_from_sql(raw).to_vec()),
        Type::CHAR => string((wire::char_from_sql(raw)? as u8 as char).to_string()),
        Type::UUID => string(format_uuid(&wire::uuid_from_sql(raw)?)),
        Type::JSON => read_json(wire::text_from_sql(raw)?)?,
        Type::JSONB => match raw.split_first() {
            Some((&JSONB_VERSION, text)) => read_json(std::str::from_utf8(text)?)?,
            _ => return Err("jsonb in a version this client does not read".into()),
        },
        Type::TIMESTAMPTZ => string(format_timestamp(wire::timestamp_from_sql(raw)?, true)?),
        Type::TIMESTAMP => string(format_timestamp(wire::timestamp_from_sql(raw)?, false)?),
        Type::DATE => string(format_date(wire::date_from_sql(raw)?)?),
        Type::TIME => string(format_time(wire::time_from_sql(raw)?)?),
        Type::TIMETZ => string(format_time_with_zone(raw)?),
        Type::INTERVAL => string(format_interval(raw)?),
        Type::NUMERIC => string(format_numeric(raw)?),
        Type::INET | Type::CIDR => {
            let inet = wire::inet_from_sql(raw)?;
            let full = if inet.addr().is_ipv4() { 32 } else { 128 };
            if *ty == Type::INET && inet.netmask() == full {
                string(inet.addr().to_string())
            } else {
                string(format!("{}/{}", inet.addr(), inet.netmask()))
            }
        }
        ref other if is_textual(other) => string(wire::text_from_sql(raw)?),
        ref other => {
            return Err(format!(
                "pg cannot read a value of type {} yet (cast it in the SQL, as column::text)",
                other.name()
            )
            .into());
        }
    })
}

fn read_json(text: &str) -> Result<Value, DecodeError> {
    Ok(crate::stdlib::json::read_json_text(text, false)?)
}

/// An array as nested Lists, one level per dimension; NULL items `()`.
fn decode_array(member: &Type, raw: &[u8]) -> Result<Value, DecodeError> {
    let array = wire::array_from_sql(raw)?;
    let lengths: Vec<usize> = array
        .dimensions()
        .map(|dimension| Ok(dimension.len as usize))
        .collect()?;
    let items: Vec<Value> = array
        .values()
        .map(|item| match item {
            None => Ok(Value::Unit),
            Some(raw) => decode_value(member, raw),
        })
        .collect()?;
    fn nest(items: &mut std::vec::IntoIter<Value>, lengths: &[usize]) -> Value {
        match lengths.split_first() {
            None => items.next().unwrap_or(Value::Unit),
            Some((length, [])) => Value::List(Arc::new(items.by_ref().take(*length).collect())),
            Some((length, inner)) => {
                Value::List(Arc::new((0..*length).map(|_| nest(items, inner)).collect()))
            }
        }
    }
    if lengths.is_empty() {
        return Ok(Value::List(Arc::new(Vec::new())));
    }
    Ok(nest(&mut items.into_iter(), &lengths))
}

fn format_uuid(bytes: &[u8; 16]) -> String {
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `2026-11-28T09:30:00.25Z` (with `zoned`, in UTC) or without the `Z`;
/// the fraction only when there is one.
fn format_timestamp(micros: i64, zoned: bool) -> Result<String, DecodeError> {
    match micros {
        i64::MAX => return Ok("infinity".to_string()),
        i64::MIN => return Ok("-infinity".to_string()),
        _ => {}
    }
    let moment = chrono::DateTime::from_timestamp_micros(micros + POSTGRES_EPOCH_UNIX_MICROS)
        .ok_or("a timestamp out of range")?;
    let text = moment
        .naive_utc()
        .format("%Y-%m-%dT%H:%M:%S%.f")
        .to_string();
    Ok(if zoned { text + "Z" } else { text })
}

fn format_date(days: i32) -> Result<String, DecodeError> {
    match days {
        i32::MAX => return Ok("infinity".to_string()),
        i32::MIN => return Ok("-infinity".to_string()),
        _ => {}
    }
    let date = chrono::NaiveDate::from_num_days_from_ce_opt(days + POSTGRES_EPOCH_DAYS_FROM_CE)
        .ok_or("a date out of range")?;
    Ok(date.format("%Y-%m-%d").to_string())
}

fn format_time(micros: i64) -> Result<String, DecodeError> {
    let seconds = u32::try_from(micros / MICROS_PER_SECOND)?;
    let nanos = u32::try_from(micros % MICROS_PER_SECOND)? * 1000;
    let time = chrono::NaiveTime::from_num_seconds_from_midnight_opt(seconds, nanos)
        // 24:00:00 is a time PostgreSQL allows and chrono does not
        .map(|time| time.format("%H:%M:%S%.f").to_string())
        .unwrap_or_else(|| "24:00:00".to_string());
    Ok(time)
}

/// timetz: the time, then the zone as seconds *west* of UTC.
fn format_time_with_zone(raw: &[u8]) -> Result<String, DecodeError> {
    let (time, zone) = raw.split_at_checked(8).ok_or("a timetz cut short")?;
    let micros = i64::from_be_bytes(time.try_into()?);
    let seconds_west = i32::from_be_bytes(zone.try_into()?);
    let seconds_east = -seconds_west;
    let sign = if seconds_east < 0 { '-' } else { '+' };
    let offset = seconds_east.unsigned_abs();
    Ok(format!(
        "{}{sign}{:02}:{:02}",
        format_time(micros)?,
        offset / 3600,
        offset % 3600 / 60
    ))
}

/// interval as an ISO-8601 duration: `P1Y2M3DT4H5M6.5S`, `PT0S` for none.
fn format_interval(raw: &[u8]) -> Result<String, DecodeError> {
    if raw.len() != 16 {
        return Err("an interval of the wrong length".into());
    }
    let micros = i64::from_be_bytes(raw[0..8].try_into()?);
    let days = i32::from_be_bytes(raw[8..12].try_into()?);
    let months = i32::from_be_bytes(raw[12..16].try_into()?);
    let mut text = "P".to_string();
    let (years, months) = (months / 12, months % 12);
    for (amount, unit) in [(years, 'Y'), (months, 'M'), (days, 'D')] {
        if amount != 0 {
            text.push_str(&format!("{amount}{unit}"));
        }
    }
    if micros != 0 {
        text.push('T');
        let hours = micros / (3600 * MICROS_PER_SECOND);
        let minutes = micros / (60 * MICROS_PER_SECOND) % 60;
        let second_micros = micros % (60 * MICROS_PER_SECOND);
        if hours != 0 {
            text.push_str(&format!("{hours}H"));
        }
        if minutes != 0 {
            text.push_str(&format!("{minutes}M"));
        }
        if second_micros != 0 {
            let seconds = second_micros as f64 / MICROS_PER_SECOND as f64;
            text.push_str(&format!("{seconds}S"));
        }
    }
    if text == "P" {
        text.push_str("T0S");
    }
    Ok(text)
}

/// numeric's binary form as decimal text, to its scale (`12.3400`).
fn format_numeric(raw: &[u8]) -> Result<String, DecodeError> {
    let word = |index: usize| -> Result<u16, DecodeError> {
        let start = index * 2;
        Ok(u16::from_be_bytes(
            raw.get(start..start + 2)
                .ok_or("a numeric cut short")?
                .try_into()?,
        ))
    };
    let count = word(0)? as usize;
    let weight = word(1)? as i16 as i32;
    let sign = word(2)?;
    let scale = word(3)? as usize;
    match sign {
        NUMERIC_NAN => return Ok("NaN".to_string()),
        NUMERIC_POSITIVE_INFINITY => return Ok("Infinity".to_string()),
        NUMERIC_NEGATIVE_INFINITY => return Ok("-Infinity".to_string()),
        _ => {}
    }
    let digits = (0..count)
        .map(|index| word(4 + index))
        .collect::<Result<Vec<u16>, _>>()?;
    let digit_at = |position: i32| -> u16 {
        // position 0 is the base-10000 digit of weight 0 (the units)
        let index = weight - position;
        if index < 0 {
            0
        } else {
            digits.get(index as usize).copied().unwrap_or(0)
        }
    };
    let mut whole = String::new();
    for position in (0..=weight.max(0)).rev() {
        let digit = digit_at(position);
        if whole.is_empty() {
            if digit != 0 {
                whole.push_str(&digit.to_string());
            }
        } else {
            whole.push_str(&format!("{digit:04}"));
        }
    }
    if whole.is_empty() {
        whole.push('0');
    }
    let mut fraction = String::new();
    let mut position = -1;
    while fraction.len() < scale {
        fraction.push_str(&format!("{:04}", digit_at(position)));
        position -= 1;
    }
    fraction.truncate(scale);
    let negative = sign == NUMERIC_NEGATIVE;
    let mut text = String::new();
    if negative {
        text.push('-');
    }
    text.push_str(&whole);
    if scale > 0 {
        text.push('.');
        text.push_str(&fraction);
    }
    Ok(text)
}

// ── transactions ────────────────────────────────────────────────────

/// How `pg.transaction` ends.
pub enum Finish {
    Commit,
    Rollback,
}

/// `pg.transaction`'s start: lease a connection, BEGIN, and answer the
/// `tx` value that owns it. `Ok(Err(value))` is the `Err` the call
/// answers (no connection, BEGIN refused); `Err(text)` a misuse to raise.
pub fn transaction_begin(pool: &Value) -> Result<Result<Value, Value>, String> {
    let pool = pool_of("transaction", pool)?;
    let mut lease = match pool.lease() {
        Ok(lease) => lease,
        Err(message) => return Ok(Err(failure("transaction", message))),
    };
    if let Err(e) = lease.client().batch_execute("BEGIN") {
        return Ok(Err(failure("transaction", describe(&e))));
    }
    Ok(Ok(Value::Native(NativeHandle::new(TransactionObject {
        lease: Mutex::new(Some(lease)),
    }))))
}

/// `pg.transaction`'s end: COMMIT or ROLLBACK, then the connection goes
/// back to the pool and the `tx` is over. `Err(value)` when COMMIT
/// failed (the transaction is rolled back then).
pub fn transaction_end(transaction: &Value, finish: Finish) -> Result<(), Value> {
    let Value::Native(native) = transaction else {
        return Ok(());
    };
    let Some(transaction) = native.0.as_any().downcast_ref::<TransactionObject>() else {
        return Ok(());
    };
    let lease = transaction
        .lease
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(mut lease) = lease else {
        return Ok(());
    };
    let statement = match finish {
        Finish::Commit => "COMMIT",
        Finish::Rollback => "ROLLBACK",
    };
    // A COMMIT that fails leaves the transaction rolled back; a ROLLBACK
    // that fails means the connection is gone, which `give_back` sees.
    lease
        .client()
        .batch_execute(statement)
        .map_err(|e| failure("transaction", describe(&e)))
}

// ── migrations ──────────────────────────────────────────────────────

fn migration_steps(value: Option<&Value>) -> Result<Vec<Vec<String>>, String> {
    let shape = "pg.migrate: steps must be a list of versions, each a list of SQL strings";
    let Some(Value::List(versions)) = value else {
        return Err(shape.to_string());
    };
    versions
        .iter()
        .enumerate()
        .map(|(index, version)| match version {
            Value::String(sql) => Ok(vec![sql.to_string()]),
            Value::List(statements) => statements
                .iter()
                .map(|statement| match statement {
                    Value::String(sql) => Ok(sql.to_string()),
                    other => Err(format!(
                        "pg.migrate: version {} holds a {}, expected SQL strings",
                        index + 1,
                        other.type_name()
                    )),
                })
                .collect(),
            other => Err(format!(
                "pg.migrate: version {} is a {}, expected a list of SQL strings",
                index + 1,
                other.type_name()
            )),
        })
        .collect()
}

fn quoted(statement: &str) -> String {
    let flat = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > QUOTED_STATEMENT_CHARS {
        let cut: String = flat.chars().take(QUOTED_STATEMENT_CHARS).collect();
        format!("{cut}...")
    } else {
        flat
    }
}

/// pg.migrate(pool, steps) -> Result<Int>: as `db.migrate`, under a
/// session advisory lock so two processes do not migrate at once.
fn migrate(args: Vec<Value>) -> Result<Value, Box<dyn std::error::Error>> {
    if args.len() != 2 {
        return Err(format!(
            "pg.migrate expects 2 arguments (pool, steps), got {}",
            args.len()
        )
        .into());
    }
    let pool = pool_of("migrate", &args[0])?;
    let steps = migration_steps(args.get(1))?;
    let mut lease = match pool.lease() {
        Ok(lease) => lease,
        Err(message) => return Ok(failure("migrate", message)),
    };
    let client = lease.client();
    if let Err(e) = client.execute("SELECT pg_advisory_lock($1)", &[&MIGRATION_LOCK_KEY]) {
        return Ok(failure(
            "migrate",
            format!("advisory lock: {}", describe(&e)),
        ));
    }
    let outcome = apply_migrations(client, &steps);
    // Released whatever happened; a connection that broke released it
    // with its session.
    let _ = client.execute("SELECT pg_advisory_unlock($1)", &[&MIGRATION_LOCK_KEY]);
    Ok(match outcome {
        Ok(version) => ok(Value::Integer(version)),
        Err(message) => failure("migrate", message),
    })
}

fn apply_migrations(client: &mut postgres::Client, steps: &[Vec<String>]) -> Result<i64, String> {
    let bookkeeping = |e: postgres::Error| format!("schema_version: {}", describe(&e));
    client
        .batch_execute("CREATE TABLE IF NOT EXISTS schema_version (version BIGINT NOT NULL)")
        .map_err(bookkeeping)?;
    let recorded = client
        .query_opt("SELECT version FROM schema_version", &[])
        .map_err(bookkeeping)?;
    let mut version: i64 = match recorded {
        Some(row) => row.try_get(0).map_err(bookkeeping)?,
        None => {
            client
                .batch_execute("INSERT INTO schema_version (version) VALUES (0)")
                .map_err(bookkeeping)?;
            0
        }
    };
    // A database past the head was written by a program with more steps
    // than these: its schema is not one this caller knows.
    if version > steps.len() as i64 {
        return Err(format!(
            "the database is at schema v{}, newer than these steps' v{}",
            version,
            steps.len()
        ));
    }
    while (version as usize) < steps.len() {
        let next = version + 1;
        client
            .batch_execute("BEGIN")
            .map_err(|e| format!("begin: {}", describe(&e)))?;
        for (index, statement) in steps[version as usize].iter().enumerate() {
            if let Err(e) = client.batch_execute(statement) {
                let _ = client.batch_execute("ROLLBACK");
                return Err(format!(
                    "migration v{next} failed at statement {} ({}): {}",
                    index + 1,
                    quoted(statement),
                    describe(&e)
                ));
            }
        }
        if let Err(e) = client.execute("UPDATE schema_version SET version = $1", &[&next]) {
            let _ = client.batch_execute("ROLLBACK");
            return Err(bookkeeping(e));
        }
        client
            .batch_execute("COMMIT")
            .map_err(|e| format!("commit: {}", describe(&e)))?;
        version = next;
    }
    Ok(version)
}

// ── TLS ─────────────────────────────────────────────────────────────

/// `tls: "require"`: rustls (the TLS reqwest runs on), the server's
/// certificate checked against the system's trust store and the host
/// name, as a browser would.
mod tls {
    use postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream};
    use std::future::Future;
    use std::io;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

    #[derive(Clone)]
    pub struct Connector {
        config: Arc<rustls::ClientConfig>,
    }

    impl Connector {
        pub fn new() -> Result<Connector, String> {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
                .map_err(|e| format!("tls: {e}"))?;
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| format!("tls: {e}"))?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
                .with_no_client_auth();
            Ok(Connector {
                config: Arc::new(config),
            })
        }
    }

    pub struct Connect {
        config: Arc<rustls::ClientConfig>,
        server_name: rustls::pki_types::ServerName<'static>,
    }

    impl<S> MakeTlsConnect<S> for Connector
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        type Stream = Stream<S>;
        type TlsConnect = Connect;
        type Error = rustls::pki_types::InvalidDnsNameError;

        fn make_tls_connect(&mut self, domain: &str) -> Result<Connect, Self::Error> {
            Ok(Connect {
                config: self.config.clone(),
                server_name: rustls::pki_types::ServerName::try_from(domain.to_string())?,
            })
        }
    }

    impl<S> TlsConnect<S> for Connect
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        type Stream = Stream<S>;
        type Error = io::Error;
        type Future = Pin<Box<dyn Future<Output = io::Result<Stream<S>>> + Send>>;

        fn connect(self, stream: S) -> Self::Future {
            let connector = tokio_rustls::TlsConnector::from(self.config);
            Box::pin(async move {
                let stream = connector.connect(self.server_name, stream).await?;
                Ok(Stream(stream))
            })
        }
    }

    pub struct Stream<S>(tokio_rustls::client::TlsStream<S>);

    impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Stream<S> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_read(context, buffer)
        }
    }

    impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Stream<S> {
        fn poll_write(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(context, buffer)
        }

        fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(context)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(context)
        }
    }

    impl<S: AsyncRead + AsyncWrite + Unpin> TlsStream for Stream<S> {
        fn channel_binding(&self) -> ChannelBinding {
            ChannelBinding::none()
        }
    }
}
