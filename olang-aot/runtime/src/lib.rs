//! The runtime of a natively compiled olang program's boxed values.

// Compiled programs call these functions, not Rust code: the compiler that
// writes the calls keeps to what each takes and gives back.
#![allow(clippy::missing_safety_doc)]
// olang's InterpreterError is large, and allowed there for the same reason.
#![allow(clippy::result_large_err)]
//!
//! The compiler gives a value a static kind wherever it can, and those
//! values are plain C. Code it cannot pin to kinds (a variable that holds
//! two, `Any`, a stdlib call, a callback) holds *boxed* values instead, and
//! a boxed value is olang's own `Value`: every operation on one is the
//! interpreter's operation, so its result and its errors are the ones
//! `olang run` gives. This crate is that bridge, a C ABI over `Value`
//! linked into the binary.
//!
//! A boxed value crosses as one word (`Olv`):
//!
//! - `0`: no value; an error is pending (`olr_error_*`).
//! - odd: an Int, the word shifted right by one (62 bits and a sign).
//! - `2`, `4`, `6`: `()`, `false`, `true`.
//! - any other: an `Arc<Value>` (`Arc::into_raw`), so copying one is a
//!   reference count.
//!
//! Operations borrow their operands and return a value the caller owns.
//!
//! Anything with semantics worth getting exactly right (an operator on
//! mixed kinds, a pattern, a struct literal) runs as a small expression in
//! an interpreter (a *site*: registered once, its operands bound as
//! `__e0`, `__e1`, ...). Common cases have fast paths before it. A
//! compiled function or lambda crosses into the interpreter (a callback
//! given to a stdlib function) as an olang function whose body indexes a
//! native handle, which calls the C code back.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use olang::Interpreter;
use olang::ast::{Expr, Statement, TypeAnnotation, TypeDecl, TypeDefinition, Value};
use olang::errtrace::Frame;
use olang::interpreter::InterpreterError;
use olang::native::{NativeHandle, NativeObject};
// Named so that its C library goes into this archive. The Rust side never
// calls it: see the dependency in Cargo.toml.
use tikv_jemalloc_sys as _;

pub type Olv = usize;

pub const ERR: Olv = 0;
pub const UNIT: Olv = 2;
pub const FALSE: Olv = 4;
pub const TRUE: Olv = 6;

const SMALL_MIN: i64 = -(1 << 62);
const SMALL_MAX: i64 = (1 << 62) - 1;

#[inline]
fn is_heap(v: Olv) -> bool {
    v > NOT_GIVEN && v & 1 == 0
}

/// A value as a word the caller owns.
pub fn enc(v: Value) -> Olv {
    match v {
        Value::Integer(n) if (SMALL_MIN..=SMALL_MAX).contains(&n) => ((n << 1) | 1) as usize,
        Value::Unit => UNIT,
        Value::Boolean(false) => FALSE,
        Value::Boolean(true) => TRUE,
        other => Arc::into_raw(Arc::new(other)) as usize,
    }
}

/// The value a word holds (a copy; the word stays the caller's).
pub fn dec(v: Olv) -> Value {
    match v {
        UNIT => Value::Unit,
        FALSE => Value::Boolean(false),
        TRUE => Value::Boolean(true),
        v if v & 1 == 1 => Value::Integer((v as i64) >> 1),
        v => {
            debug_assert!(v != ERR);
            unsafe { (*(v as *const Value)).clone() }
        }
    }
}

/// A heap word's value, borrowed.
fn peek<'a>(v: Olv) -> Option<&'a Value> {
    if is_heap(v) {
        Some(unsafe { &*(v as *const Value) })
    } else {
        None
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_dup_heap(v: Olv) -> Olv {
    if is_heap(v) {
        unsafe { Arc::increment_strong_count(v as *const Value) };
    }
    v
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_drop_heap(v: Olv) {
    if is_heap(v) {
        unsafe { Arc::decrement_strong_count(v as *const Value) };
    }
}

// ---------------------------------------------------------------- errors

thread_local! {
    static PENDING: RefCell<Option<InterpreterError>> = const { RefCell::new(None) };
    static POOL: RefCell<Vec<Pooled>> = const { RefCell::new(Vec::new()) };
    /// The last undefined name that had a hint, and the hint (`olr_hint`).
    static HINT: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

thread_local! {
    /// The program's functions the pending error has left so far,
    /// innermost first.
    static TRACE: RefCell<Vec<Noted>> = const { RefCell::new(Vec::new()) };
    /// The frames of an error handed to the interpreter (a compiled
    /// callback's), with its text: when that error comes back out of the
    /// interpreter it keeps them.
    static CROSSED: RefCell<Option<Crossed>> = const { RefCell::new(None) };
    /// Where the pending error was raised, when that is in code loaded at
    /// run time: the compiled program's own line is its call of that code.
    static PLACED: RefCell<Option<olang::ast::ErrorLocation>> = const { RefCell::new(None) };
    /// An error raised in loaded code, on its way to `fail`.
    static LOADED_ERROR: RefCell<Option<(Option<olang::ast::ErrorLocation>, Vec<Noted>)>> = const { RefCell::new(None) };
    /// Where the pending error went, for `runtime.last_error()`.
    static WENT: RefCell<Went> = const { RefCell::new(Went { frames: Vec::new(), called_at: None, unplaced: false }) };
    /// The place `olr_note_place` gave for the frame noted next.
    static NEXT_PLACE: Cell<Option<NextPlace>> = const { Cell::new(None) };
    /// The line `olr_typed_line` gave for the frame noted next, 0 none.
    static TYPED_LINE: Cell<u32> = const { Cell::new(0) };
    /// The frames of loaded code an error left, on its way to `fail`.
    static LOADED_WENT: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    /// The pending error refused a function's arguments: the run had not
    /// entered that function yet.
    static ARGS_REFUSED: Cell<bool> = const { Cell::new(false) };
    /// Set by `leave_out_frames`, read by `olr_over_range`.
    static OVER_RANGE: Cell<bool> = const { Cell::new(false) };
    /// Whether CROSSED holds one, read after every call that answers.
    static HAS_CROSSED: Cell<bool> = const { Cell::new(false) };
}

/// An error handed to the interpreter: its text, the frames it had left
/// and its place in loaded code.
struct Crossed {
    text: String,
    frames: Vec<Noted>,
    placed: Option<olang::ast::ErrorLocation>,
    went: Went,
}

/// The way an error went through the program: every function it left,
/// innermost first, each with the line it was at. `TRACE` is the error
/// report's call stack, which leaves some of them out and has no lines.
#[derive(Default)]
struct Went {
    frames: Vec<Frame>,
    /// The line and file the last of them was called at: where the next
    /// one was.
    called_at: Option<(u32, u32)>,
    /// The last came without a place (typed code, an island's).
    unplaced: bool,
}

/// The most frames kept, as `olang::errtrace` does.
const MOST_WENT: usize = 64;

/// What `olr_note_place` was told.
#[derive(Clone, Copy)]
struct NextPlace {
    now: (u32, u32),
    called_at: (u32, u32),
    /// The function's own file and the line it is declared on.
    declared: (u32, u32),
    has_statements: bool,
}

/// The line of a place (`OL_P` of olang_boxed.h).
fn line_in(place: u32) -> u32 {
    place & ((1 << 23) - 1)
}

/// The full path of the program's file `id`, as the run names it.
fn full_path(id: u32) -> Option<String> {
    static FULL: OnceLock<Vec<String>> = OnceLock::new();
    let files = PROGRAM_FILES.get()?;
    let full = FULL.get_or_init(|| {
        let full =
            |p: &String| std::fs::canonicalize(p).map_or(p.clone(), |p| p.display().to_string());
        files.paths.iter().map(full).collect()
    });
    full.get(id as usize).cloned()
}

impl Went {
    /// `typed`: the line typed code gave for this frame, 0 when it has none.
    fn left(&mut self, name: &str, place: Option<NextPlace>, typed: u32) {
        // a deep recursion leaves thousands more
        if self.frames.len() >= MOST_WENT {
            return;
        }
        let Some(place) = place else {
            self.push(Frame {
                file: None,
                line: typed as _,
                function: Some(name.to_string()),
            });
            self.unplaced = true;
            return;
        };
        // the innermost function is where the error is, any other where it
        // called the one before
        let mut at = self.called_at.unwrap_or(place.now);
        if std::mem::take(&mut self.unplaced) {
            // A line typed code did not know (a function it calls from
            // two lines) stays 0, but for the one it failed at.
            if place.now != place.called_at
                && let Some(first) = self.frames.iter_mut().find(|f| f.file.is_none())
                && first.line == 0
            {
                first.line = line_in(place.now.0);
            }
            for frame in self.frames.iter_mut().filter(|f| f.file.is_none()) {
                frame.file = full_path(place.declared.1);
            }
            at = if typed == 0 {
                place.declared
            } else {
                (typed, place.declared.1)
            };
        } else if !place.has_statements && at == place.called_at {
            // an expression has no line of its own
            at = place.declared;
        }
        self.called_at = Some(place.called_at);
        self.push(Frame {
            file: full_path(at.1),
            line: line_in(at.0),
            function: Some(name.to_string()),
        });
    }

    fn push(&mut self, frame: Frame) {
        if self.frames.len() < MOST_WENT {
            self.frames.push(frame);
        }
    }
}

/// The engine's frames for an error that compiled code raised, without the
/// first: the bridge it called that code through (`lambda_for`).
fn without_bridge(mut frames: Vec<Frame>) -> Vec<Frame> {
    if frames
        .first()
        .is_some_and(|f| f.line <= 1 && f.function.as_deref().is_none_or(|n| n == "<lambda>"))
    {
        frames.remove(0);
    }
    frames
}

/// Where the function the pending error is leaving was, and where it was
/// called: a place and a file each; then its own file, the line it is
/// declared on and whether its body is a block. `olr_note_frame` follows.
#[unsafe(no_mangle)]
pub extern "C" fn olr_note_place(
    line: u32,
    file: u32,
    caller_line: u32,
    caller_file: u32,
    own_file: u32,
    declared: u32,
    has_statements: i32,
) {
    NEXT_PLACE.set(Some(NextPlace {
        now: (line, file),
        called_at: (caller_line, caller_file),
        declared: (declared, own_file),
        has_statements: has_statements != 0,
    }));
}

/// The line typed code was at in the function `olr_note_frame` notes next.
#[unsafe(no_mangle)]
pub extern "C" fn olr_typed_line(line: u32) {
    TYPED_LINE.set(line);
}

/// A function an error has left.
struct Noted {
    /// Its call depth.
    depth: i32,
    name: String,
    /// Whether the error is placed at a statement of its own.
    inside: bool,
}

/// `name`, a builtin of olang's, failed: take out of the pending error's
/// frames those the run does not list. `map`, `filter`, `fold` and
/// `map_update` are loops of the run's own code, which lists what they
/// call. Any other builtin calls through the interpreter, and an error
/// placed at the statement that called the builtin ends its call stack
/// there, but for a statement at a file's top level. There, a `map`,
/// `filter` or `fold` over a Range lists nothing, and has the place.
fn leave_out_frames(name: &str, over_range: bool) {
    TRACE.with(|t| {
        let mut frames = t.borrow_mut();
        let at_top = frames.last().is_some_and(|outermost| outermost.depth == 1);
        match name {
            "map" | "filter" | "fold" if over_range && at_top => {
                frames.clear();
                OVER_RANGE.set(true);
            }
            "map" | "filter" | "fold" | "map_update" => {}
            _ if !at_top && frames.iter().all(|frame| !frame.inside) => frames.clear(),
            _ => {}
        }
    });
}

/// The builtins whose type errors the run's bytecode tier raises itself.
/// Those of any other it has from the interpreter, as a text.
const RAISED_BY_THE_TIER: [&str; 18] = [
    "concat",
    "cons",
    "contains",
    "entries",
    "head",
    "len",
    "map_get",
    "map_has_key",
    "map_keys",
    "map_len",
    "map_remove",
    "map_set",
    "map_values",
    "math.to_degrees",
    "math.to_radians",
    "skip",
    "str.length",
    "tail",
];

thread_local! {
    /// The last type error that the run has as a text: one a builtin
    /// raised, or the call of what is no function.
    static AS_TEXT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// What the run says of a call of no function whose callee has no name,
/// around the error itself, when a function's caller is told of it.
const IN_A_FUNCTION: (&str, &str) = (
    "inside a compiled function, ",
    " — a parameter or local named like the function it shadows is the usual cause; `olang check` names the parameter",
);

/// `name`, a builtin, failed. Where that is a `map`, `filter` or `fold` at
/// a file's top level and the error a type error that another builtin
/// raised under it, the run has only the error's text, and reports a
/// runtime error of it.
fn word_type_error(name: &str) {
    PENDING.with(|p| {
        let mut pending = p.borrow_mut();
        let Some(InterpreterError::TypeError { message }) = pending.as_ref() else {
            return;
        };
        let is_loop = matches!(name, "map" | "filter" | "fold");
        // the depth of the outermost function the error has left; none
        // where the builtin itself raised it
        let outermost = TRACE.with(|t| t.borrow().last().map(|frame| frame.depth));
        if is_loop && outermost == Some(1) {
            if AS_TEXT
                .with(|text| text.borrow_mut().take_if(|text| text == message))
                .is_some()
            {
                let (before, after) = IN_A_FUNCTION;
                let bare = message
                    .strip_prefix(before)
                    .and_then(|m| m.strip_suffix(after))
                    .unwrap_or(message);
                let message = format!("Type error: {bare}");
                *pending = Some(InterpreterError::RuntimeError { message });
            }
        } else if !RAISED_BY_THE_TIER.contains(&name) && !(is_loop && outermost.is_some()) {
            AS_TEXT.with(|text| *text.borrow_mut() = Some(message.clone()));
        }
    });
}

/// `result` of a call of a function. `callee` says, once the call has
/// failed, which builtin that was and whether it had a Range first.
fn called<'a>(
    r: Result<Value, InterpreterError>,
    callee: impl FnOnce() -> (Option<&'a str>, bool),
) -> Olv {
    let answer = result(r);
    if answer == ERR
        && let (Some(name), over_range) = callee()
    {
        word_type_error(name);
        leave_out_frames(name, over_range);
    }
    answer
}

/// Whether the pending error left a `map`, `filter` or `fold` over a Range
/// at a file's top level: its place is that call's.
#[unsafe(no_mangle)]
pub extern "C" fn olr_over_range() -> i32 {
    OVER_RANGE.replace(false) as i32
}

/// The interpreter gave a value: an error it was handed on the way is
/// caught (`attempt`), and its frames are no later error's. The engine saw
/// it leave a bridge and nothing before that, so `runtime.last_error()` is
/// given the rest, and so is a `value` that holds the frames itself
/// (`runtime.call_budget`).
fn forget_crossed(value: Value) -> Value {
    if !HAS_CROSSED.replace(false) {
        return value;
    }
    let crossed = CROSSED.with(|c| c.borrow_mut().take());
    let (Some(crossed), Some((message, engine))) = (crossed, olang::errtrace::last()) else {
        return value;
    };
    // the message is the error's text without its kind
    if !crossed.text.ends_with(&message) {
        return value;
    }
    let seen = olang::errtrace::frames_value(&engine);
    let mut frames = crossed.went.frames;
    frames.extend(without_bridge(engine));
    frames.truncate(MOST_WENT);
    let frames = olang::errtrace::dedup(frames);
    let whole = olang::errtrace::frames_value(&frames);
    olang::errtrace::keep(&message, frames);
    match &value {
        Value::Map(fields) if fields.get("frames") == Some(&seen) => {
            let mut fields = (**fields).clone();
            fields.insert("frames".to_string(), whole);
            Value::Map(Arc::new(fields))
        }
        _ => value,
    }
}

fn fail(e: InterpreterError) -> Olv {
    // the frames it left before the interpreter took it, compared by the
    // text the interpreter carried; then its kind, as it was raised
    let crossed = CROSSED.with(|c| c.borrow_mut().take());
    let loaded = LOADED_WENT.with(|l| std::mem::take(&mut *l.borrow_mut()));
    ARGS_REFUSED.set(false);
    let mut went = Went::default();
    let (frames, placed) = match crossed {
        Some(crossed) if crossed.text == crossing_text(&e) => {
            went = crossed.went;
            // loaded code called the compiled function: where that call came
            // from is still the place of the compiled one that called it
            without_bridge(loaded)
                .into_iter()
                .for_each(|frame| went.push(frame));
            (crossed.frames, crossed.placed)
        }
        _ => {
            went.frames = loaded;
            match LOADED_ERROR.with(|l| l.borrow_mut().take()) {
                Some((placed, frames)) => (frames, placed),
                None => (Vec::new(), None),
            }
        }
    };
    TRACE.with(|t| *t.borrow_mut() = frames);
    WENT.with(|w| *w.borrow_mut() = went);
    PLACED.with(|p| *p.borrow_mut() = placed);
    let e = restore_kind(e);
    PENDING.with(|p| *p.borrow_mut() = Some(e));
    ERR
}

/// An error's text as it crosses into the interpreter (a compiled
/// callback's error reaches it as a runtime error with this message).
fn crossing_text(e: &InterpreterError) -> String {
    match e {
        InterpreterError::RuntimeError { message } => message.clone(),
        e => e.to_string(),
    }
}

/// The pending error, given to the interpreter: its frames wait for it
/// to come back.
fn take_pending_crossing() -> InterpreterError {
    let e = take_pending();
    let frames = TRACE.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let placed = PLACED.with(|p| p.borrow_mut().take());
    let went = WENT.with(|w| std::mem::take(&mut *w.borrow_mut()));
    CROSSED.with(|c| {
        *c.borrow_mut() = Some(Crossed {
            text: crossing_text(&e),
            frames,
            placed,
            went,
        })
    });
    HAS_CROSSED.set(true);
    e
}

/// A compiled function entered while the profiler runs: its frame goes
/// on the thread's shadow stack, named and placed as the run names it
/// (`name`, declared in file `file`), so the sampler and the heap
/// profile's sites see it. Returns whether a frame was pushed; the
/// function pops it when it returns. Off, this is one relaxed load.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_frame_push(name: *const c_char, file: u32) -> i32 {
    if !olang::profile::enabled() {
        return 0;
    }
    // Both are static C strings: their addresses are stable, which the
    // profiler's name memo keys on.
    let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return 0;
    };
    let file = PATH_PTRS
        .get()
        .and_then(|p| p.get(file as usize))
        .and_then(|&p| unsafe { CStr::from_ptr(p as *const c_char) }.to_str().ok());
    olang::profile::push_at(name, file, olang::profile::Tier::Native) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_frame_pop() {
    olang::profile::pop();
}

/// A value's text, for a debugger to print (`ol_show` in the C). The text
/// is never freed: nobody is left to free it.
#[unsafe(no_mangle)]
pub extern "C" fn olr_show(v: Olv) -> *const c_char {
    let text = match v {
        ERR => "(no value)".to_string(),
        // a parameter whose argument was not given (OLV_MISSING)
        8 => "(not given)".to_string(),
        v => peek(v).map_or_else(|| dec(v).to_string(), |value| value.to_string()),
    };
    std::ffi::CString::new(text.replace('\0', "\\0"))
        .unwrap_or_default()
        .into_raw()
}

/// The error leaving a compiled function at call depth `depth`: its
/// frame joins the trace, with whether the error is placed `inside` it. A
/// call that went too deep never entered.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_note_frame(name: *const c_char, depth: i32, inside: i32) {
    let place = NEXT_PLACE.take();
    let typed = TYPED_LINE.take();
    if depth > 100_000 {
        return;
    }
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    WENT.with(|w| {
        let mut went = w.borrow_mut();
        match place {
            Some(place) if ARGS_REFUSED.replace(false) => went.called_at = Some(place.called_at),
            // without the module a name is followed by
            place => went.left(name.split(" (").next().unwrap_or(&name), place, typed),
        }
    });
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        // Not deeper than the last frame noted: that error was caught and
        // this is a new one.
        if t.last().is_some_and(|last| last.depth <= depth) {
            t.clear();
        }
        t.push(Noted {
            depth,
            name,
            inside: inside != 0,
        });
    });
}

/// Errors raised in compiled code called back through the interpreter
/// (`AotFn::index`), which can only hand back a message: the interpreter
/// makes it a runtime error. Kept here by that message, so the error
/// that comes back out of the interpreter is the one raised, with its
/// kind. A few at once, for callbacks on several threads.
static CALLBACK_ERRORS: Mutex<Vec<(String, InterpreterError)>> = Mutex::new(Vec::new());

fn keep_callback_error(e: InterpreterError) -> String {
    let message = e.to_string();
    if let Ok(mut kept) = CALLBACK_ERRORS.lock() {
        if kept.len() >= 16 {
            kept.remove(0);
        }
        kept.push((message.clone(), e));
    }
    message
}

/// The error a callback raised, when `e` is the interpreter's runtime
/// error made of its message.
fn restore_kind(e: InterpreterError) -> InterpreterError {
    let InterpreterError::RuntimeError { message } = &e else {
        return e;
    };
    let Ok(mut kept) = CALLBACK_ERRORS.lock() else {
        return e;
    };
    if kept.is_empty() {
        return e;
    }
    match kept.iter().rposition(|(m, _)| m == message) {
        Some(i) => kept.remove(i).1,
        None => e,
    }
}

fn fail_msg(msg: impl Into<String>) -> Olv {
    fail(InterpreterError::RuntimeError {
        message: msg.into(),
    })
}

fn fail_type(msg: impl Into<String>) -> Olv {
    fail(InterpreterError::TypeError {
        message: msg.into(),
    })
}

fn take_pending() -> InterpreterError {
    PENDING
        .with(|p| p.borrow_mut().take())
        .unwrap_or_else(|| InterpreterError::RuntimeError {
            message: "unknown error".into(),
        })
}

fn result(r: Result<Value, InterpreterError>) -> Olv {
    match r {
        Ok(v) => enc(forget_crossed(v)),
        Err(e) => fail(e),
    }
}

/// Raise a runtime error with this message.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_raise(msg: *const c_char) -> Olv {
    fail_msg(
        unsafe { CStr::from_ptr(msg) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// The help the report of an undefined variable `name` ends with, should
/// the error just raised for it reach the top.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_hint(name: *const c_char, hint: *const c_char) {
    let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    HINT.with(|h| *h.borrow_mut() = Some((text(name), text(hint))));
}

/// Raise a type error with this message.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_raise_type(msg: *const c_char) -> Olv {
    fail_type(
        unsafe { CStr::from_ptr(msg) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Raise the error olang raises for a value of the wrong kind where a
/// Bool is needed.
#[unsafe(no_mangle)]
pub extern "C" fn olr_raise_condition(v: Olv) -> Olv {
    let name = dec(v).type_name();
    // The interpreter's own wording (interpreter/ops.rs `condition_error`).
    fail_type(format!(
        "a condition must be a Bool, got {name}: say what is meant (`len(xs) > 0`, \
         `x != ()`, `s != \"\"`)"
    ))
}

/// The program's files, by module: their paths, and how the entry was
/// named with its source, for an uncaught error's report.
struct ProgramFiles {
    paths: Vec<String>,
    entry_shown: String,
    entry_source: String,
}

static PROGRAM_FILES: OnceLock<ProgramFiles> = OnceLock::new();
/// The program's file paths as the C side holds them (static strings),
/// by file id: a profiler frame's file, read in place.
static PATH_PTRS: OnceLock<Vec<usize>> = OnceLock::new();

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_program_files(
    paths: *const *const c_char,
    n: usize,
    entry_shown: *const c_char,
    entry_source: *const c_char,
) {
    let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    let _ = PATH_PTRS.set((0..n).map(|i| unsafe { *paths.add(i) } as usize).collect());
    let paths = (0..n).map(|i| text(unsafe { *paths.add(i) })).collect();
    let _ = PROGRAM_FILES.set(ProgramFiles {
        paths,
        entry_shown: text(entry_shown),
        entry_source: text(entry_source),
    });
}

/// The column of the innermost statement starting on `line` of
/// `source`: `olang run` places an error at the statement running when
/// it was raised. (The compiler's `report::statement_columns`, over one
/// line.)
fn statement_column(source: &str, line: u32) -> u32 {
    fn walk(v: &serde_json::Value, line: u64, out: &mut Option<u32>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(serde_json::Value::Object(loc)) = m.get("Located")
                    && loc.get("line").and_then(|l| l.as_u64()) == Some(line)
                    && let Some(c) = loc.get("column").and_then(|c| c.as_u64())
                {
                    *out = Some(c as u32);
                }
                for x in m.values() {
                    walk(x, line, out);
                }
            }
            serde_json::Value::Array(xs) => {
                for x in xs {
                    walk(x, line, out);
                }
            }
            _ => {}
        }
    }
    let mut out = None;
    if let Ok(program) = olang::parser::Parser::new().parse(source)
        && let Ok(v) = serde_json::to_value(&program)
    {
        walk(&v, line as u64, &mut out);
    }
    out.unwrap_or(1)
}

/// What stands in for a function of the engine's that the build left out
/// because the program cannot reach it (olang-aot's leave_out.rs).
/// Nothing calls it unless the capability profile missed something.
#[unsafe(no_mangle)]
pub extern "C" fn olr_left_out() -> ! {
    olang::stdlib::tty::restore_terminal();
    use std::io::Write;
    let _ = std::io::stdout().flush();
    eprintln!(
        "olang-aot: the program reached a part of olang its build left out. \
         This is a fault in olang-aot; building with OLANG_AOT_LEAN=0 avoids it."
    );
    std::process::exit(70)
}

/// An error the program did not catch, raised at `line` of module
/// `module`: reported as `olang run` reports it, and the process ends
/// with status 1.
#[unsafe(no_mangle)]
pub extern "C" fn olr_die(module: u32, line: u32) -> ! {
    let e = take_pending();
    // kept from an error the program caught, it is another name's
    let hint = match (&e, HINT.with(|h| h.borrow_mut().take())) {
        (InterpreterError::UndefinedVariable { name }, Some((hinted, hint))) if *name == hinted => {
            Some(hint)
        }
        _ => None,
    };
    olang::stdlib::tty::restore_terminal();
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let mut frames = TRACE.with(|t| std::mem::take(&mut *t.borrow_mut()));
    if let InterpreterError::UndefinedVariable { name } = &e
        && UNBOUND.with(|u| u.borrow().as_ref() == Some(name))
    {
        frames.drain(..frames.len().saturating_sub(1));
    }
    let placed = PLACED.with(|p| p.borrow_mut().take());
    let call_stack: Vec<String> = frames.into_iter().rev().map(|frame| frame.name).collect();
    let files = PROGRAM_FILES.get();
    let (shown, source) = match files {
        Some(f) => (f.entry_shown.clone(), f.entry_source.clone()),
        None => (String::from("program"), String::new()),
    };
    // A module's file is named by its path, read when the report is
    // made; the entry's by the name it was given.
    let module_file = match files {
        Some(f) if module > 0 => f.paths.get(module as usize).cloned(),
        _ => None,
    };
    // the column above the line (the compiler's `report::place`)
    let (line, column) = (line & 0x7f_ffff, line >> 23);
    let in_loaded_code = placed.map(|mut place| {
        place.call_stack = call_stack.clone();
        place
    });
    let location = in_loaded_code.or_else(|| {
        (line > 0).then(|| {
            let module_source = match &module_file {
                Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
                None => source.clone(),
            };
            olang::ast::ErrorLocation {
                line,
                column: if column > 0 {
                    column
                } else {
                    statement_column(&module_source, line)
                },
                file: module_file.clone(),
                call_stack,
                hint: hint.clone(),
            }
        })
    });
    let interpreter = olang::Interpreter::new();
    let report = olang::cli::execution_error_report(
        &e,
        std::path::Path::new(&shown),
        &interpreter,
        location,
        &source,
    );
    eprint!("{report}");
    eprintln!("ERROR: Error executing file: Execution failed");
    std::process::exit(1)
}

// ---------------------------------------------------------- interpreters

static ENTRY_FILE: OnceLock<String> = OnceLock::new();
/// What every interpreter replays before its first use: the program's
/// types, so its struct literals, variants and patterns mean what they
/// mean in the program, and its traits and impls, whose methods call
/// compiled code through names defined first.
enum Decl {
    Statement(Statement),
    /// A record type or another alias: its target, which the interpreters
    /// of every thread share.
    Alias(String, Arc<TypeAnnotation>),
    Define(String, Value),
}

static DECLS: Mutex<Vec<Arc<Decl>>> = Mutex::new(Vec::new());
/// How many DECLS has: an interpreter that has replayed fewer learns the
/// rest before its next use.
static DECLARED: AtomicUsize = AtomicUsize::new(0);

/// Add declarations every interpreter must know.
fn declare(decls: Vec<Decl>) {
    let mut all = DECLS.lock().unwrap();
    all.extend(decls.into_iter().map(|d| {
        Arc::new(match d {
            Decl::Statement(Statement::TypeDecl(TypeDecl {
                name,
                definition: TypeDefinition::Alias { target },
                ..
            })) => Decl::Alias(name, Arc::new(target)),
            d => d,
        })
    }));
    DECLARED.store(all.len(), Ordering::Release);
}

/// An interpreter, and how many of DECLS it has replayed.
struct Pooled {
    interpreter: Box<Interpreter>,
    declared: usize,
}

impl Pooled {
    /// A copy, with the modules loaded into this one.
    fn copied(&self) -> Pooled {
        Pooled {
            interpreter: Box::new(self.interpreter.thread_safe_clone()),
            declared: self.declared,
        }
    }

    fn catch_up(&mut self) -> Result<(), InterpreterError> {
        let missed: Vec<Arc<Decl>> = DECLS.lock().unwrap()[self.declared..].to_vec();
        self.declared += missed.len();
        missed
            .iter()
            .try_for_each(|d| replay(&mut self.interpreter, d).map(|_| ()))
    }
}

fn replay(it: &mut Interpreter, d: &Decl) -> Result<Value, InterpreterError> {
    match d {
        Decl::Statement(st) => it.eval_statement(st),
        Decl::Alias(name, target) => {
            it.note_type_alias(name.clone(), target.clone());
            Ok(Value::Unit)
        }
        Decl::Define(name, v) => {
            it.define_variable(name.clone(), v.clone());
            Ok(Value::Unit)
        }
    }
}

fn new_interpreter() -> Pooled {
    let started = std::time::Instant::now();
    let it = prepared(Box::new(Interpreter::new()));
    if std::env::var_os("OLANG_AOT_TRACE").is_some() {
        eprintln!(
            "olang-aot: an interpreter for thread {:?} in {:.1} ms",
            std::thread::current().name().unwrap_or("?"),
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
    it
}

fn make_interpreter() -> Box<Interpreter> {
    prepared(Box::new(Interpreter::new())).interpreter
}

/// `it`, knowing the program's file, its packages and its declarations.
fn prepared(mut it: Box<Interpreter>) -> Pooled {
    if let Some(f) = ENTRY_FILE.get() {
        let path = std::path::Path::new(f);
        it.set_current_file(path);
        if let Some(dir) = path.parent() {
            it.add_project_dependencies(dir);
        }
    }
    let decls = DECLS.lock().map(|d| d.clone()).unwrap_or_default();
    for d in &decls {
        let _ = replay(&mut it, d);
    }
    Pooled {
        interpreter: it,
        declared: decls.len(),
    }
}

/// Run `f` with an interpreter of this thread's own. A callback that
/// comes back into compiled code and needs one gets another, so no two
/// uses ever share one.
fn with_interp<R>(f: impl FnOnce(&mut Interpreter) -> R) -> R {
    let mut it = POOL
        .with(|p| p.borrow_mut().pop())
        .unwrap_or_else(new_interpreter);
    if it.declared != DECLARED.load(Ordering::Acquire) {
        // an error is the declaration's own statement's to raise
        let _ = it.catch_up();
    }
    let r = f(&mut it.interpreter);
    POOL.with(|p| p.borrow_mut().push(it));
    r
}

// Code that arrives while the program runs (`meta.eval`,
// `runtime.load_module`) is olang source, so the interpreter runs it, and as
// under `olang run` it needs the bytecode tier (the VM and its JIT) to be
// fast. Everything else the program hands over is small and runs no olang
// function: a tier would only cost it. So the interpreters with a tier are
// others than POOL's, and there are none until such code is first asked for.

/// How often the modules loaded at run time have changed, counting from 1
/// with the first code of any kind; 0 in a program that has asked for none.
static LOADS: AtomicU64 = AtomicU64::new(0);

/// The interpreter that last loaded a module, copied, and the count in LOADS
/// then. A loaded module's scope and types are only in the interpreter that
/// loaded it: a thread's own is made from this one.
static LOADER: Mutex<Option<(u64, Pooled)>> = Mutex::new(None);

thread_local! {
    /// This thread's interpreters with a tier, and the loads each knows.
    static TIERED: RefCell<Vec<(u64, Pooled)>> = const { RefCell::new(Vec::new()) };
    /// Whether a function of loaded code is what this thread last entered.
    static IN_LOADED: Cell<bool> = const { Cell::new(false) };
}

fn has_loaded() -> bool {
    LOADS.load(Ordering::Acquire) != 0
}

fn tiered_interpreter(current: u64) -> (u64, Pooled) {
    if let Ok(loader) = LOADER.lock()
        && let Some((loads, it)) = loader.as_ref()
    {
        return (*loads, it.copied());
    }
    let mut it = Box::new(Interpreter::new());
    // on a function's first call, as `olang run` has it
    it.enable_bytecode_tier(1, false);
    (current, prepared(it))
}

/// Run `f` as `with_interp` does, with an interpreter that has a tier and
/// every module loaded so far. Its calls count on from the program's, for
/// the limit on call depth is one for both. What `f` fails with keeps its
/// place and its frames when loaded code raised it.
///
/// `loaded` says that `f` calls a function of loaded code.
fn with_tier(
    loaded: bool,
    f: impl FnOnce(&mut Interpreter) -> Result<Value, InterpreterError>,
) -> Result<Value, InterpreterError> {
    with_tiered(loaded, |pooled| f(&mut pooled.interpreter))
}

/// The same, with what the interpreter has been told of the program.
fn with_tiered(
    loaded: bool,
    f: impl FnOnce(&mut Pooled) -> Result<Value, InterpreterError>,
) -> Result<Value, InterpreterError> {
    let current = LOADS.load(Ordering::Acquire);
    let kept = TIERED.with(|t| {
        let mut pool = t.borrow_mut();
        pool.retain(|(loads, _)| *loads == current);
        pool.pop()
    });
    let (loads, mut pooled) = kept.unwrap_or_else(|| tiered_interpreter(current));
    if pooled.declared != DECLARED.load(Ordering::Acquire) {
        // as in `with_interp`
        let _ = pooled.catch_up();
    }
    let depth = call_depth();
    pooled
        .interpreter
        .set_call_depth_base(depth.max(0) as usize);
    let outer = IN_LOADED.replace(loaded);
    let answer = f(&mut pooled);
    IN_LOADED.set(outer);
    let it = &mut pooled.interpreter;
    if let Err(e) = &answer {
        note_loaded_frames(error_location(it), depth, e);
        LOADED_WENT.with(|l| *l.borrow_mut() = olang::errtrace::take_pending());
    }
    it.clear_pending_error();
    it.set_call_depth_base(0);
    TIERED.with(|t| t.borrow_mut().push((loads, pooled)));
    answer
}

/// Run `f`, a call of `name` that brings code in, and have the interpreters
/// used from here on know the modules it loaded.
fn with_loader(
    name: &str,
    f: impl FnOnce(&mut Interpreter) -> Result<Value, InterpreterError>,
) -> Result<Value, InterpreterError> {
    let _ = LOADS.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
    // evaluated code runs in an interpreter of its own and leaves nothing
    if name == "meta.eval" {
        return with_tier(false, f);
    }
    let mut published = None;
    let answer = with_tiered(false, |pooled| {
        let before = LOADS.load(Ordering::Acquire);
        let answer = f(&mut pooled.interpreter);
        // a load that failed left the modules as they were
        if matches!(answer, Ok(Value::Ok(_) | Value::Boolean(true)))
            && let Ok(mut loader) = LOADER.lock()
        {
            let mut copy = pooled.copied();
            let loads = LOADS.load(Ordering::Acquire) + 1;
            if loads == before + 1 {
                published = Some(loads);
            } else if let Some((_, other)) = loader.as_ref() {
                // another thread loaded a module meanwhile
                let mut scopes = other.interpreter.module_scopes_for_test();
                scopes.extend(copy.interpreter.module_scopes_for_test());
                copy.interpreter.set_module_scopes(scopes);
            }
            *loader = Some((loads, copy));
            LOADS.store(loads, Ordering::Release);
        }
        answer
    });
    // the one that loaded the module knows it already
    if let Some(loads) = published {
        TIERED.with(|t| {
            if let Some((known, _)) = t.borrow_mut().last_mut() {
                *known = loads;
            }
        });
    }
    answer
}

/// Whether `f` is a function of code loaded at run time.
fn is_loaded(f: &Value) -> bool {
    matches!(f, Value::Function(_)) && compiled(f).is_none()
}

/// The interpreter a call needs.
enum Needs {
    Plain,
    /// One with a tier, for a builtin or for a function of loaded code.
    Tier {
        loaded: bool,
    },
    /// The call, of this builtin, brings code in.
    Loader(&'static str),
}

impl Needs {
    fn of(callee: &Value, args: &[Value]) -> Needs {
        if let Value::Builtin(b) = callee {
            for name in ["meta.eval", "runtime.load_module", "runtime.unload_module"] {
                if *b.name == *name {
                    return Needs::Loader(name);
                }
            }
            // A builtin given compiled functions only calls those. With a
            // tier it would compile the bridge of each.
            if has_loaded()
                && args.iter().any(|a| compiled(a).is_some())
                && !args.iter().any(is_loaded)
            {
                return Needs::Plain;
            }
        }
        if has_loaded() {
            Needs::Tier {
                loaded: is_loaded(callee),
            }
        } else {
            Needs::Plain
        }
    }

    fn run(
        self,
        f: impl FnOnce(&mut Interpreter) -> Result<Value, InterpreterError>,
    ) -> Result<Value, InterpreterError> {
        match self {
            Needs::Plain => with_interp(f),
            Needs::Tier { loaded } => with_tier(loaded, f),
            Needs::Loader(name) => with_loader(name, f),
        }
    }
}

/// The place and the frames of the error `it` just failed with; line 0
/// when it left no statement, only functions that are one expression. The
/// interpreter keeps those frames for the statement the error leaves next,
/// so one that fails is run here to have them.
fn error_location(it: &mut Interpreter) -> Option<olang::ast::ErrorLocation> {
    static FAILS: OnceLock<Option<Statement>> = OnceLock::new();
    let fails = FAILS.get_or_init(|| {
        let program = olang::parser::Parser::new().parse("1 / 0").ok()?;
        let mut stmt = program.statements.into_iter().next()?;
        while let Statement::Located { stmt: inner, .. } = stmt {
            stmt = *inner;
        }
        Some(Statement::Located {
            line: 0,
            column: 0,
            stmt: Box::new(stmt),
        })
    });
    // what `runtime.last_error()` will tell is not to hear of it
    let trace = olang::errtrace::take_pending();
    if let Some(fails) = fails {
        let _ = it.eval_statement(fails);
    }
    olang::errtrace::begin();
    for frame in trace {
        olang::errtrace::note(false, (0, 0), frame);
    }
    it.take_error_location()
}

/// The frames and place of `error` in loaded code, as the interpreter gives
/// them, for `fail` to find: called at `depth`.
fn note_loaded_frames(
    location: Option<olang::ast::ErrorLocation>,
    depth: i32,
    error: &InterpreterError,
) {
    let Some(mut place) = location else {
        return;
    };
    let placed = place.line > 0;
    if !placed
        && let InterpreterError::UndefinedVariable { name } = error
        && let Some(hint) = place.hint.take()
    {
        HINT.with(|h| *h.borrow_mut() = Some((name.clone(), hint)));
    }
    let mut names = std::mem::take(&mut place.call_stack);
    CROSSED.with(|c| {
        let mut crossed = c.borrow_mut();
        // raised by a compiled function the loaded code called, whose
        // bridge is the innermost frame here
        let from_compiled = crossed.is_some();
        if from_compiled {
            names.pop();
        }
        if names.is_empty() {
            return;
        }
        let frames = names.into_iter().enumerate().rev().map(|(i, name)| Noted {
            depth: depth + 1 + i as i32,
            name,
            inside: placed,
        });
        match crossed.as_mut() {
            Some(error) => error.frames.extend(frames),
            None => LOADED_ERROR
                .with(|l| *l.borrow_mut() = Some((placed.then_some(place), frames.collect()))),
        }
    });
}

/// The program's call depth on this thread: a variable of the C code.
static DEPTH_AT: OnceLock<extern "C" fn() -> *mut i32> = OnceLock::new();

#[unsafe(no_mangle)]
pub extern "C" fn olr_depth_at(at: extern "C" fn() -> *mut i32) {
    let _ = DEPTH_AT.set(at);
}

fn call_depth() -> i32 {
    DEPTH_AT.get().map_or(0, |at| unsafe { *at() })
}

/// Enter compiled code from the interpreter. A function of loaded code that
/// calls back is a frame too. The engine does not say how many of its own
/// there are, so they count as one: a recursion that goes back and forth is
/// held to the limit, and loaded frames between two crossings are not.
fn from_interpreter(call: impl FnOnce() -> Olv) -> Olv {
    if !IN_LOADED.get() {
        return call();
    }
    let depth = DEPTH_AT.get().map(|at| at());
    if let Some(depth) = depth {
        unsafe { *depth += 1 };
    }
    IN_LOADED.set(false);
    let answer = call();
    IN_LOADED.set(true);
    if let Some(depth) = depth {
        unsafe { *depth -= 1 };
    }
    answer
}

/// Start the runtime: the program's file, as a whole path and as the build
/// was given it, and its arguments. The program's own first argument is the
/// latter, as it is under `olang run`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_init(
    argc: i32,
    argv: *const *const c_char,
    file: *const c_char,
    shown: *const c_char,
) {
    let file = unsafe { CStr::from_ptr(file) }
        .to_string_lossy()
        .into_owned();
    let abs = std::fs::canonicalize(&file)
        .map(|p| p.display().to_string())
        .unwrap_or(file);
    let _ = ENTRY_FILE.set(abs);
    let mut args = vec![
        unsafe { CStr::from_ptr(shown) }
            .to_string_lossy()
            .into_owned(),
    ];
    for i in 1..argc as usize {
        let a = unsafe { CStr::from_ptr(*argv.add(i)) };
        args.push(a.to_string_lossy().into_owned());
    }
    olang::stdlib::os::set_script_args(args);
}

/// Declare a type (or anything else every interpreter must know), as a
/// statement in JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_declare(json: *const c_char) -> Olv {
    unsafe { olr_declare_with(json, std::ptr::null(), std::ptr::null(), 0) }
}

/// Declare a statement in JSON with these names (`n` of them, values
/// borrowed) defined first: a trait or an impl whose method bodies call
/// the compiled methods by those names.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_declare_with(
    json: *const c_char,
    names: *const *const c_char,
    vals: *const Olv,
    n: usize,
) -> Olv {
    let s = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    let st: Statement = match serde_json::from_str(&s) {
        Ok(st) => st,
        Err(e) => return fail_msg(format!("olang-aot: a declaration did not load: {e}")),
    };
    let mut decls: Vec<Decl> = (0..n)
        .map(|i| unsafe {
            Decl::Define(
                CStr::from_ptr(*names.add(i)).to_string_lossy().into_owned(),
                dec(*vals.add(i)),
            )
        })
        .collect();
    decls.push(Decl::Statement(st));
    declare(decls);
    // learnt now by one interpreter, for the error it may raise; the others
    // learn it before their next use
    learnt()
}

/// Have an interpreter of this thread's learn what was just declared.
fn learnt() -> Olv {
    let r = POOL.with(|p| p.borrow_mut().last_mut().map_or(Ok(()), Pooled::catch_up));
    match r {
        Ok(()) => UNIT,
        Err(e) => fail(e),
    }
}

/// A struct type whose name the program declares more than once.
struct StructType {
    json: &'static CStr,
    declaration: OnceLock<StructDeclaration>,
    declared: AtomicBool,
}

struct StructDeclaration {
    statement: Statement,
    name: String,
    /// The fields whose types are checked.
    checks: HashMap<String, olang::ast::FieldTypeCheck>,
}

static STRUCT_TYPES: RwLock<Vec<&'static StructType>> = RwLock::new(Vec::new());

impl StructType {
    fn declaration(&self) -> &StructDeclaration {
        self.declaration.get_or_init(|| {
            let statement: Statement =
                serde_json::from_str(&self.json.to_string_lossy()).expect("a type parses");
            let Statement::TypeDecl(decl) = &statement else {
                unreachable!("a type is a type declaration")
            };
            let checks = match &decl.definition {
                olang::ast::TypeDefinition::Struct { fields } => fields
                    .iter()
                    .filter_map(|f| {
                        let check = olang::ast::FieldTypeCheck::from_annotation(
                            &f.field_type,
                            &decl.type_params,
                        )?;
                        Some((f.name.clone(), check))
                    })
                    .collect(),
                _ => HashMap::new(),
            };
            StructDeclaration {
                name: decl.name.clone(),
                checks,
                statement,
            }
        })
    }
}

fn struct_type(id: i64) -> &'static StructType {
    STRUCT_TYPES.read().unwrap()[id as usize]
}

/// Register such a type (JSON, a string literal of the binary); its
/// number. It is declared when its statement runs (`olr_declare_type`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_type(json: *const c_char) -> i64 {
    let json: &'static CStr = unsafe { CStr::from_ptr(json) };
    let mut all = STRUCT_TYPES.write().unwrap();
    let declaration = OnceLock::new();
    all.push(Box::leak(Box::new(StructType {
        json,
        declaration,
        declared: AtomicBool::new(false),
    })));
    (all.len() - 1) as i64
}

/// The type's statement runs: a literal of its name is of it from here,
/// until another type of that name is declared.
#[unsafe(no_mangle)]
pub extern "C" fn olr_declare_type(id: i64) -> Olv {
    let ty = struct_type(id);
    declare(vec![Decl::Statement(ty.declaration().statement.clone())]);
    ty.declared.store(true, Ordering::Release);
    learnt()
}

/// A literal of struct type `id`, whatever other type of its name was
/// declared last. `site_id` is the literal with its field values as
/// operands, in the order of `vals`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_struct(id: i64, site_id: i64, vals: *const Olv, n: usize) -> Olv {
    let ty = struct_type(id);
    if !ty.declared.load(Ordering::Acquire) {
        // above its declaration the name is another's, or nobody's
        return unsafe { olr_eval(site_id, vals, n) };
    }
    let site = site(site_id);
    let Statement::Expression(Expr::StructLiteral(literal)) = site.statement() else {
        return fail_msg("internal error in olang-aot: a struct literal's site is none");
    };
    let declaration = ty.declaration();
    let vals: Vec<Value> = (0..n).map(|i| dec(unsafe { *vals.add(i) })).collect();
    let fits = literal.fields.iter().zip(&vals).all(|(field, v)| {
        declaration
            .checks
            .get(&field.name)
            .is_none_or(|check| passes(check, v))
    });
    if fits {
        let mut fields = olang::ast::ValueMap::default();
        for (field, v) in literal.fields.iter().zip(vals) {
            fields.insert(field.name.clone(), v);
        }
        return enc(Value::Struct {
            type_name: olang::ast::TypeName::new(&declaration.name),
            fields: Arc::new(fields).into(),
        });
    }
    // the error is the interpreter's, from one that is told of this type
    // alone and not used again
    let mut it = make_interpreter();
    if let Err(e) = it.eval_statement(&declaration.statement) {
        return fail(e);
    }
    for (i, v) in vals.into_iter().enumerate() {
        it.define_variable(operand(i), v);
    }
    let answer = it.eval_statement(site.statement());
    result(answer)
}

/// A variant of an enum: the value itself, or for one that takes `arity`
/// values its constructor (-1: none).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_variant(
    type_name: *const c_char,
    name: *const c_char,
    arity: i64,
) -> Olv {
    let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    enc(match usize::try_from(arity) {
        Ok(arity) => Value::enum_constructor(text(type_name), text(name), arity),
        Err(_) => Value::enum_of(
            text(type_name),
            text(name),
            olang::ast::EnumVariantData::Unit,
        ),
    })
}

/// Run a `use` (a statement in JSON) of one of olang's modules where the
/// program has it, for the error it raises when the module lacks a name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_use(json: *const c_char, importer: *const c_char) -> Olv {
    let s = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    match serde_json::from_str::<Statement>(&s) {
        Ok(st) => match with_interp(|it| it.eval_statement(&st)) {
            Ok(_) => UNIT,
            Err(mut e) => {
                // the interpreter takes every `use` for the entry's
                if let InterpreterError::FunctionNotFoundInModule { file_path, .. } = &mut e {
                    *file_path = unsafe { importing_file(importer) };
                }
                fail(e)
            }
        },
        Err(e) => fail_msg(format!("olang-aot: a `use` did not load: {e}")),
    }
}

/// The file an import's error names: `importer`, or the entry for NULL.
unsafe fn importing_file(importer: *const c_char) -> Option<String> {
    if importer.is_null() {
        return ENTRY_FILE.get().cloned();
    }
    Some(
        unsafe { CStr::from_ptr(importer) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Raise the error of a `use` that lists a name one of the program's files
/// does not share. `parts` is JSON: the name, the module as the `use`
/// writes it, what the module shares, and the names close to the missing
/// one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_raise_not_shared(
    parts: *const c_char,
    importer: *const c_char,
) -> Olv {
    let parts = unsafe { CStr::from_ptr(parts) }.to_string_lossy();
    match serde_json::from_str(&parts) {
        Ok((function_name, module_path, available_functions, suggestions)) => {
            fail(InterpreterError::FunctionNotFoundInModule {
                function_name,
                module_path,
                available_functions,
                suggestions,
                file_path: unsafe { importing_file(importer) },
            })
        }
        Err(e) => fail_msg(format!("olang-aot: an import's error did not load: {e}")),
    }
}

/// Raise the error of a `use` (`json`, in the file `importer`) of a module
/// found nowhere when the program was compiled. An interpreter in that
/// file looks for it again, for the error names the places searched;
/// `message` stands in should it be there now.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_raise_no_module(
    json: *const c_char,
    importer: *const c_char,
    message: *const c_char,
) -> Olv {
    let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy();
    let mut it = make_interpreter();
    it.set_current_file(std::path::Path::new(&*text(importer)));
    if let Ok(Statement::UseDecl(u)) = serde_json::from_str::<Statement>(&text(json))
        && it.resolve_use(&u.path.join(".")).is_err()
        && let Err(mut e) = it.eval_statement(&Statement::UseDecl(u))
    {
        // the lean runtime is built without these two, which olang has
        if let InterpreterError::ModuleNotFound {
            available_modules, ..
        } = &mut e
        {
            for module in ["gui", "toad"] {
                if !available_modules.iter().any(|have| have == module) {
                    available_modules.push(module.to_string());
                }
            }
        }
        return fail(e);
    }
    fail_msg(text(message))
}

/// Whether a name's value is still the one an import gave it, as the run
/// tells them apart (interpreter/modules.rs `same_binding`): by identity
/// where values are shared, by value for the rest.
#[unsafe(no_mangle)]
pub extern "C" fn olr_same_binding(a: Olv, b: Olv) -> i32 {
    if a == b {
        return 1;
    }
    let same = match (&dec(a), &dec(b)) {
        (Value::Function(x), Value::Function(y)) => Arc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => x.name == y.name,
        (Value::List(x), Value::List(y)) => Arc::ptr_eq(x, y),
        (Value::Map(x), Value::Map(y)) => Arc::ptr_eq(x, y),
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x.to_bits() == y.to_bits(),
        _ => false,
    };
    same as i32
}

/// Raise the error of a name nothing binds yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_raise_undefined(name: *const c_char) -> Olv {
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    fail(InterpreterError::UndefinedVariable { name })
}

thread_local! {
    /// The program's files this thread is loading, outermost first.
    static LOADING: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// The name `olr_raise_unbound` last raised for.
    static UNBOUND: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The same for a top-level name whose binding has not run yet. The run
/// lists only the function the file's top level called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_raise_unbound(name: *const c_char) -> Olv {
    let text = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    UNBOUND.with(|u| *u.borrow_mut() = Some(text));
    unsafe { olr_raise_undefined(name) }
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_load_begin(module: u32) {
    LOADING.with(|l| l.borrow_mut().push(module));
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_load_end() {
    LOADING.with(|l| l.borrow_mut().pop());
}

/// A `use` of a file that has begun to load and not ended: an error where
/// this thread is loading it (the files import each other), which names
/// the files of the ring. 0 for the error.
#[unsafe(no_mangle)]
pub extern "C" fn olr_load_again(module: u32) -> i32 {
    let ring = LOADING.with(|l| {
        let loading = l.borrow();
        let start = loading.iter().position(|&m| m == module)?;
        Some(
            loading[start..]
                .iter()
                .copied()
                .chain([module])
                .collect::<Vec<u32>>(),
        )
    });
    let Some(ring) = ring else {
        return 1;
    };
    let paths = PROGRAM_FILES
        .get()
        .map(|f| f.paths.as_slice())
        .unwrap_or_default();
    let shown: Vec<&str> = ring
        .iter()
        .map(|&m| paths.get(m as usize).map_or("?", String::as_str))
        .collect();
    fail(InterpreterError::CircularDependencyDetected {
        cycle_path: shown.join(" → "),
    });
    0
}

/// Whether olang's module `module` has `member`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_has_member(module: *const c_char, member: *const c_char) -> i32 {
    let text = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy();
    let (module, member) = (text(module), text(member));
    with_interp(|it| it.module_members(&module))
        .is_some_and(|members| members.iter().any(|have| *have == member)) as i32
}

// ------------------------------------------------------------- constants

#[unsafe(no_mangle)]
pub extern "C" fn olr_int(n: i64) -> Olv {
    enc(Value::Integer(n))
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_float(x: f64) -> Olv {
    enc(Value::Float(x))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_str(s: *const u8, n: usize) -> Olv {
    let bytes = unsafe { std::slice::from_raw_parts(s, n) };
    enc(Value::String(Arc::new(
        String::from_utf8_lossy(bytes).into_owned(),
    )))
}

/// A value from its JSON form (a literal the compiler could not write in
/// C, such as a pattern's).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_value_json(json: *const c_char) -> Olv {
    let s = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    match serde_json::from_str::<Value>(&s) {
        Ok(v) => enc(v),
        Err(e) => fail_msg(format!("olang-aot: a constant did not load: {e}")),
    }
}

/// An Int beyond the small range, or the value's Int. `ok` says whether
/// the value is an Int at all.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_as_int(v: Olv, ok: *mut bool) -> i64 {
    let r = match v {
        v if v & 1 == 1 => Some((v as i64) >> 1),
        v => match peek(v) {
            Some(Value::Integer(n)) => Some(*n),
            _ => None,
        },
    };
    unsafe { *ok = r.is_some() };
    r.unwrap_or(0)
}

/// A Float's value; `ok` false when it is not a Float.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_as_float(v: Olv, ok: *mut bool) -> f64 {
    let r = match peek(v) {
        Some(Value::Float(x)) => Some(*x),
        _ => None,
    };
    unsafe { *ok = r.is_some() };
    r.unwrap_or(0.0)
}

// ----------------------------------------------------------------- sites

/// An expression the interpreter runs for the compiled code. A program
/// registers every one it has before it starts, and a run uses few of
/// them: it stays the JSON in the binary until it is first evaluated.
struct Site {
    json: &'static CStr,
    stmt: OnceLock<Statement>,
    arity: usize,
}

impl Site {
    fn of(expr: Expr, arity: usize) -> Site {
        Site {
            json: c"",
            stmt: OnceLock::from(Statement::Expression(expr)),
            arity,
        }
    }

    fn statement(&self) -> &Statement {
        self.stmt.get_or_init(
            || match serde_json::from_str(&self.json.to_string_lossy()) {
                Ok(expr) => Statement::Expression(expr),
                Err(e) => {
                    eprintln!("olang-aot: a site did not load: {e}");
                    std::process::exit(70);
                }
            },
        )
    }
}

static SITES: RwLock<Vec<Arc<Site>>> = RwLock::new(Vec::new());

fn operand(i: usize) -> String {
    format!("__e{i}")
}

/// Register an expression (JSON, a string literal of the binary) whose
/// free names are `__e0`..`__e{n-1}`; its number for `olr_eval`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_site(json: *const c_char, arity: usize) -> i64 {
    let json: &'static CStr = unsafe { CStr::from_ptr(json) };
    let mut sites = SITES.write().unwrap();
    sites.push(Arc::new(Site {
        json,
        stmt: OnceLock::new(),
        arity,
    }));
    (sites.len() - 1) as i64
}

fn site(i: i64) -> Arc<Site> {
    SITES.read().unwrap()[i as usize].clone()
}

/// `object.member(...)` where the object is a module loaded at run time: the
/// member, when `s` is that call with `vals` as they stand.
fn loaded_member(s: &Site, vals: &[Value]) -> Option<Value> {
    let Some(Value::Struct {
        type_name, fields, ..
    }) = vals.first()
    else {
        return None;
    };
    if *type_name != "Module" {
        return None;
    }
    let Statement::Expression(Expr::Call { callee, arguments }) = s.statement() else {
        return None;
    };
    let Expr::FieldAccess { object, field } = &**callee else {
        return None;
    };
    let is_operand =
        |e: &Expr, i: usize| matches!(e, Expr::Identifier(name) if *name == operand(i));
    let as_they_stand = is_operand(object, 0)
        && arguments.len() + 1 == vals.len()
        && arguments
            .iter()
            .enumerate()
            .all(|(i, a)| matches!(a, olang::ast::Argument::Positional(e) if is_operand(e, i + 1)));
    let member = as_they_stand
        .then(|| fields.get(field).cloned())
        .flatten()?;
    let full = matches!(&member, Value::Function(f) if f.parameters.len() == arguments.len());
    (full && is_loaded(&member)).then_some(member)
}

fn eval_site(s: &Site, vals: &[Value]) -> Result<Value, InterpreterError> {
    if !has_loaded() {
        return with_interp(|it| run_site(it, s, vals));
    }
    // called without the site: its operands would be new top-level names to
    // the tier at each call
    if let Some(member) = loaded_member(s, vals) {
        return with_tier(true, |it| it.call_function(member, vals[1..].to_vec()));
    }
    with_tier(false, |it| run_site(it, s, vals))
}

fn run_site(it: &mut Interpreter, s: &Site, vals: &[Value]) -> Result<Value, InterpreterError> {
    for (i, v) in vals.iter().enumerate() {
        it.define_variable(operand(i), v.clone());
    }
    let r = it.eval_statement(s.statement());
    for i in 0..vals.len() {
        it.define_variable(operand(i), Value::Unit);
    }
    r
}

/// Evaluate a site with these operands (borrowed).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_eval(site_id: i64, vals: *const Olv, n: usize) -> Olv {
    let s = site(site_id);
    debug_assert_eq!(s.arity, n);
    count_site(site_id);
    let vals: Vec<Value> = (0..n).map(|i| dec(unsafe { *vals.add(i) })).collect();
    result(eval_site(&s, &vals))
}

// --------------------------------------------------------------- operators

/// The operator codes the C side passes with a site, for the fast paths.
const OP_ADD: i32 = 0;
const OP_SUB: i32 = 1;
const OP_MUL: i32 = 2;
const OP_DIV: i32 = 3;
const OP_EQ: i32 = 5;
const OP_NE: i32 = 6;
const OP_LT: i32 = 7;
const OP_LE: i32 = 8;
const OP_GT: i32 = 9;
const OP_GE: i32 = 10;

fn bool_olv(b: bool) -> Olv {
    if b { TRUE } else { FALSE }
}

/// A binary operator: its fast paths, else `site` (`__e0 op __e1`).
#[unsafe(no_mangle)]
pub extern "C" fn olr_binop(site_id: i64, op: i32, a: Olv, b: Olv) -> Olv {
    // two small Ints (a caller that skipped the C fast path, such as
    // `x = x + 1` handing x over): overflow goes to the site, which raises
    if a & b & 1 == 1 {
        let (p, q) = ((a as i64) >> 1, (b as i64) >> 1);
        let r = match op {
            OP_ADD => p.checked_add(q),
            OP_SUB => p.checked_sub(q),
            OP_MUL => p.checked_mul(q),
            OP_LT => return bool_olv(p < q),
            OP_LE => return bool_olv(p <= q),
            OP_GT => return bool_olv(p > q),
            OP_GE => return bool_olv(p >= q),
            _ => None,
        };
        if let Some(r) = r {
            return enc(Value::Integer(r));
        }
    }
    // two strings, the commonest operands here that are not numbers
    if let (Some(Value::String(s)), Some(Value::String(t))) = (peek(a), peek(b)) {
        match op {
            OP_EQ => return bool_olv(s == t),
            OP_NE => return bool_olv(s != t),
            OP_LT => return bool_olv(s < t),
            OP_LE => return bool_olv(s <= t),
            OP_GT => return bool_olv(s > t),
            OP_GE => return bool_olv(s >= t),
            OP_ADD => {
                let mut out = String::with_capacity(s.len() + t.len());
                out.push_str(s);
                out.push_str(t);
                return enc(Value::String(Arc::new(out)));
            }
            _ => {}
        }
    }
    // `x == ()` and `x != ()`, the presence test, answer for every value
    // but a native one (which gets the first word on any operation)
    if (op == OP_EQ || op == OP_NE)
        && (a == UNIT || b == UNIT)
        && !matches!(peek(a), Some(Value::Native(_)))
        && !matches!(peek(b), Some(Value::Native(_)))
    {
        return bool_olv((a == b) == (op == OP_EQ));
    }
    // Floats compared, alone or with an Int (as the interpreter's
    // int_float_eq: equal only to the Int it holds exactly)
    if op == OP_EQ || op == OP_NE {
        let small_int = |w: Olv| (w & 1 == 1).then_some((w as i64) >> 1);
        let same = match (peek(a), peek(b)) {
            (Some(Value::Float(p)), Some(Value::Float(q))) => Some(p == q),
            (Some(Value::Float(f)), None) => small_int(b).map(|i| int_float_eq(i, *f)),
            (None, Some(Value::Float(f))) => small_int(a).map(|i| int_float_eq(i, *f)),
            _ => None,
        };
        if let Some(same) = same {
            return bool_olv(same == (op == OP_EQ));
        }
    }
    // an Int and a Float added, taken or multiplied: a Float, while it is
    // finite (the interpreter raises otherwise, through the site below)
    if matches!(op, OP_ADD | OP_SUB | OP_MUL) {
        let small_int = |w: Olv| (w & 1 == 1).then_some(((w as i64) >> 1) as f64);
        let pair = match (peek(a), peek(b)) {
            (Some(Value::Float(p)), None) => small_int(b).map(|q| (*p, q)),
            (None, Some(Value::Float(q))) => small_int(a).map(|p| (p, *q)),
            _ => None,
        };
        if let Some((p, q)) = pair {
            let r = match op {
                OP_ADD => p + q,
                OP_SUB => p - q,
                _ => p * q,
            };
            if r.is_finite() {
                return enc(Value::Float(r));
            }
        }
    }
    // Floats, or an Int and a Float, ordered (an Int exactly a Float's)
    if matches!(op, OP_LT | OP_LE | OP_GT | OP_GE) {
        const EXACT: i64 = 1 << 53;
        let as_float = |w: Olv| match peek(w) {
            Some(Value::Float(f)) => Some(*f),
            None if w & 1 == 1 && ((w as i64) >> 1).abs() <= EXACT => {
                Some(((w as i64) >> 1) as f64)
            }
            _ => None,
        };
        let any_float =
            matches!(peek(a), Some(Value::Float(_))) || matches!(peek(b), Some(Value::Float(_)));
        if any_float && let (Some(p), Some(q)) = (as_float(a), as_float(b)) {
            return bool_olv(match op {
                OP_LT => p < q,
                OP_LE => p <= q,
                OP_GT => p > q,
                _ => p >= q,
            });
        }
    }
    // two Floats: their sum, difference, product or quotient while finite
    if let (Some(Value::Float(p)), Some(Value::Float(q))) = (peek(a), peek(b)) {
        let (p, q) = (*p, *q);
        let r = match op {
            OP_ADD => Some(p + q),
            OP_SUB => Some(p - q),
            OP_MUL => Some(p * q),
            OP_DIV if q != 0.0 => Some(p / q),
            _ => None,
        };
        if let Some(r) = r
            && r.is_finite()
        {
            return enc(Value::Float(r));
        }
    }
    if op == OP_ADD
        && let (Some(Value::List(left)), Some(Value::List(right))) = (peek(a), peek(b))
    {
        let mut items = Vec::with_capacity(left.len() + right.len());
        items.extend_from_slice(left);
        items.extend_from_slice(right);
        return enc(Value::List(Arc::new(items)));
    }
    let (x, y) = (dec(a), dec(b));
    match (&x, &y) {
        (Value::Float(p), Value::Float(q)) => {
            let (p, q) = (*p, *q);
            let r = match op {
                OP_ADD => Some(p + q),
                OP_SUB => Some(p - q),
                OP_MUL => Some(p * q),
                OP_DIV if q != 0.0 => Some(p / q),
                _ => None,
            };
            if let Some(r) = r
                && r.is_finite()
            {
                return enc(Value::Float(r));
            }
            match op {
                OP_LT => return bool_olv(p < q),
                OP_LE => return bool_olv(p <= q),
                OP_GT => return bool_olv(p > q),
                OP_GE => return bool_olv(p >= q),
                _ => {}
            }
        }
        (Value::Unit, Value::Unit) if op == OP_EQ || op == OP_NE => {
            return bool_olv(op == OP_EQ);
        }
        _ => {}
    }
    result(eval_site(&site(site_id), &[x, y]))
}

/// `xs + ys` where `xs` is handed over (owned): a list nothing else
/// holds is extended in place, as the interpreter extends a sum's
/// unshared left side.
#[unsafe(no_mangle)]
pub extern "C" fn olr_add_move(site_id: i64, a: Olv, b: Olv) -> Olv {
    if let (Some(Value::List(_)), Some(Value::List(extra))) = (peek(a), peek(b)) {
        let extra = extra.clone();
        let held: Arc<Value> = unsafe { Arc::from_raw(a as *const Value) };
        let left = Arc::try_unwrap(held).unwrap_or_else(|shared| (*shared).clone());
        let mut items = left.into_items().expect("a list");
        items.extend(extra.iter().cloned());
        return enc(Value::List(Arc::new(items)));
    }
    let r = olr_binop(site_id, OP_ADD, a, b);
    olr_drop_heap(a);
    r
}

/// A value's truth where a Bool is required: 1, 0, or -1 with the error
/// pending.
#[unsafe(no_mangle)]
pub extern "C" fn olr_truth(v: Olv) -> i32 {
    match v {
        TRUE => 1,
        FALSE => 0,
        v => {
            olr_raise_condition(v);
            -1
        }
    }
}

// ------------------------------------------------------------- reading

/// `o.name`, as the interpreter reads it (a record's field, a map's key,
/// a module's member, a native's field).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_field(site_id: i64, o: Olv, name: *const c_char) -> Olv {
    if let Some(v) = peek(o) {
        let key = || unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("");
        match v {
            Value::Map(m) => return enc(m.get(key()).cloned().unwrap_or(Value::Unit)),
            Value::Struct { fields, type_name } if type_name != "Module" => {
                if let Some(f) = fields.get(key()) {
                    return enc(f.clone());
                }
                if olang::ast::reads_absent_as_unit(v) {
                    return UNIT;
                }
            }
            _ => {}
        }
    }
    result(eval_site(&site(site_id), &[dec(o)]))
}

/// `o[k]`: lists by an Int in range, else the interpreter.
#[unsafe(no_mangle)]
pub extern "C" fn olr_index(site_id: i64, o: Olv, k: Olv) -> Olv {
    if k & 1 == 1
        && let Some(Value::List(items) | Value::Tuple(items)) = peek(o)
    {
        let i = (k as i64) >> 1;
        if i >= 0 && (i as usize) < items.len() {
            return enc(items[i as usize].clone());
        }
    }
    result(eval_site(&site(site_id), &[dec(o), dec(k)]))
}

/// A word for a value that stays where it is: a small Int, a constant,
/// or the address of the value itself (borrowed: never dropped or kept).
fn borrowed_word(v: &Value) -> Olv {
    match v {
        Value::Integer(n) if (SMALL_MIN..=SMALL_MAX).contains(n) => ((n << 1) | 1) as usize,
        Value::Unit => UNIT,
        Value::Boolean(false) => FALSE,
        Value::Boolean(true) => TRUE,
        other => other as *const Value as usize,
    }
}

/// `o[k]` for one operation: the item where it lies in the list, or the
/// interpreter's answer, which `*hold` keeps until the caller drops it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_index_ref(site_id: i64, o: Olv, k: Olv, hold: *mut Olv) -> Olv {
    if k & 1 == 1
        && let Some(Value::List(items) | Value::Tuple(items)) = peek(o)
    {
        let i = (k as i64) >> 1;
        if i >= 0 && (i as usize) < items.len() {
            return borrowed_word(&items[i as usize]);
        }
    }
    let r = olr_index(site_id, o, k);
    unsafe { *hold = r };
    r
}

/// `o.name` for one operation, as `olr_index_ref`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_field_ref(
    site_id: i64,
    o: Olv,
    name: *const c_char,
    hold: *mut Olv,
) -> Olv {
    if let Some(v) = peek(o) {
        let key = || unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("");
        match v {
            Value::Map(m) => {
                if let Some(f) = m.get(key()) {
                    return borrowed_word(f);
                }
            }
            Value::Struct { fields, type_name } if type_name != "Module" => {
                if let Some(f) = fields.get(key()) {
                    return borrowed_word(f);
                }
            }
            _ => {}
        }
    }
    let r = unsafe { olr_field(site_id, o, name) };
    unsafe { *hold = r };
    r
}

// ---------------------------------------------------------- collections

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_list(items: *const Olv, n: usize) -> Olv {
    let v: Vec<Value> = (0..n).map(|i| dec(unsafe { *items.add(i) })).collect();
    enc(Value::List(Arc::new(v)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_tuple(items: *const Olv, n: usize) -> Olv {
    let v: Vec<Value> = (0..n).map(|i| dec(unsafe { *items.add(i) })).collect();
    enc(Value::Tuple(Arc::new(v)))
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_ok(v: Olv) -> Olv {
    enc(Value::Ok(Box::new(dec(v))))
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_err(v: Olv) -> Olv {
    enc(Value::Err(Box::new(dec(v))))
}

/// `v?`: an Ok's payload (`*out`, return 1), an Err to return from the
/// function (`*out`, return 0), or -1 with an error pending.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_try(v: Olv, out: *mut Olv) -> i32 {
    match dec(v) {
        ok @ Value::Ok(_) => {
            unsafe { *out = enc(ok.into_payload().unwrap_or(Value::Unit)) };
            1
        }
        err @ Value::Err(_) => {
            unsafe { *out = enc(err) };
            0
        }
        _ => {
            fail_type("Try operator can only be used on Result values");
            -1
        }
    }
}

/// A template's text: each part as interpolation shows it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_template(site_id: i64, parts: *const Olv, n: usize) -> Olv {
    let vals: Vec<Value> = (0..n).map(|i| dec(unsafe { *parts.add(i) })).collect();
    if vals
        .iter()
        .all(|v| matches!(v, Value::String(_) | Value::Integer(_)))
    {
        let mut out = String::new();
        for v in &vals {
            match v {
                Value::String(s) => out.push_str(s),
                Value::Integer(i) => out.push_str(&i.to_string()),
                _ => unreachable!(),
            }
        }
        return enc(Value::String(Arc::new(out)));
    }
    result(eval_site(&site(site_id), &vals))
}

// --------------------------------------------------------------- loops

/// What `for` walks over a value: its items, or the error.
pub enum Iter {
    Items {
        items: Vec<Value>,
        at: usize,
    },
    /// A list walked in place: each item is cloned as it is reached.
    List {
        items: Arc<Vec<Value>>,
        at: usize,
    },
    /// `a..b` over small Ints: no list at all.
    Ints {
        next: i64,
        end: i64,
    },
}

/// Begin `for x in a..b` (`inclusive`: `a..=b`): counted natively when
/// both ends are small Ints, else through the range site.
#[unsafe(no_mangle)]
pub extern "C" fn olr_range_iter(site_id: i64, a: Olv, b: Olv, inclusive: i32) -> *mut Iter {
    if a & 1 == 1 && b & 1 == 1 {
        let start = (a as i64) >> 1;
        let end = (b as i64) >> 1;
        let end = if inclusive != 0 { end + 1 } else { end };
        return Box::into_raw(Box::new(Iter::Ints {
            next: start,
            end: end.max(start),
        }));
    }
    let r = olr_range(site_id, a, b);
    if r == ERR {
        return std::ptr::null_mut();
    }
    let it = olr_iter(r);
    olr_drop_heap(r);
    it
}

/// Begin a `for` over `v`; NULL with the error pending when it cannot be
/// walked.
#[unsafe(no_mangle)]
pub extern "C" fn olr_iter(v: Olv) -> *mut Iter {
    if let Some(Value::List(items) | Value::Tuple(items)) = peek(v) {
        return Box::into_raw(Box::new(Iter::List {
            items: items.clone(),
            at: 0,
        }));
    }
    let val = dec(v);
    let items = match &val {
        Value::List(items) | Value::Tuple(items) => items.as_ref().clone(),
        Value::Range {
            start,
            end,
            inclusive,
        } => {
            let (start, end) = (*start, *end);
            let end = if *inclusive {
                end.saturating_add(1)
            } else {
                end
            };
            (start..end.max(start)).map(Value::Integer).collect()
        }
        Value::String(s) => s
            .chars()
            .map(|c| Value::String(Arc::new(c.to_string())))
            .collect(),
        other => {
            if let Some(items) = olang::stdlib::persistent::items(other) {
                items
            } else {
                let hint = match other {
                    Value::Map(_) | Value::Struct { .. } => {
                        " — iterate its pairs with `for (k, v) in entries(m)`"
                    }
                    _ => "",
                };
                fail_type(format!(
                    "cannot iterate over a {}{}",
                    other.type_name(),
                    hint
                ));
                return std::ptr::null_mut();
            }
        }
    };
    Box::into_raw(Box::new(Iter::Items { items, at: 0 }))
}

/// The next item (owned), or 0 at the end.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_next(it: *mut Iter) -> Olv {
    match unsafe { &mut *it } {
        Iter::Ints { next, end } => {
            if *next < *end && (SMALL_MIN..=SMALL_MAX).contains(next) {
                let v = ((*next << 1) | 1) as usize;
                *next += 1;
                v
            } else if *next < *end {
                *next += 1;
                enc(Value::Integer(*next - 1))
            } else {
                ERR
            }
        }
        Iter::List { items, at } => {
            if *at < items.len() {
                *at += 1;
                enc(items[*at - 1].clone())
            } else {
                ERR
            }
        }
        Iter::Items { items, at } => {
            if *at < items.len() {
                let v = std::mem::replace(&mut items[*at], Value::Unit);
                *at += 1;
                enc(v)
            } else {
                ERR
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_iter_free(it: *mut Iter) {
    if !it.is_null() {
        drop(unsafe { Box::from_raw(it) });
    }
}

/// A range value, for `a..b` outside a `for`.
#[unsafe(no_mangle)]
pub extern "C" fn olr_range(site_id: i64, a: Olv, b: Olv) -> Olv {
    result(eval_site(&site(site_id), &[dec(a), dec(b)]))
}

// ---------------------------------------------------------- functions

/// A compiled function or lambda: C code and the values it captured.
pub struct AotFn {
    code: extern "C" fn(*const Olv, *const Olv, usize) -> Olv,
    captured: Vec<Olv>,
    arity: usize,
    /// The code takes its first argument when the call's count carries
    /// `HAND0` (a lambda that hands its first parameter on).
    takes_first: bool,
}

/// `OL_HAND0` of olang_boxed.h: the caller hands `args[0]` over.
const HAND0: usize = 1 << 62;

impl std::fmt::Debug for AotFn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<compiled function/{}>", self.arity)
    }
}

impl Drop for AotFn {
    fn drop(&mut self) {
        for v in &self.captured {
            olr_drop_heap(*v);
        }
    }
}

// Captured values are immutable olang values; the handle is shared like
// any other.
unsafe impl Send for AotFn {}
unsafe impl Sync for AotFn {}

impl AotFn {
    fn call(&self, args: &[Olv]) -> Olv {
        (self.code)(self.captured.as_ptr(), args.as_ptr(), args.len())
    }
}

impl NativeObject for AotFn {
    fn module(&self) -> &'static str {
        "aot"
    }
    fn type_name(&self) -> &'static str {
        "Function"
    }
    fn display(&self) -> String {
        "<function>".into()
    }
    fn native_eq(&self, other: &dyn NativeObject) -> bool {
        std::ptr::eq(
            self as *const _ as *const u8,
            other as *const _ as *const u8,
        )
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    /// The interpreter calls a compiled function through here: the
    /// arguments come as one List.
    fn index(&self, key: &Value) -> Option<Result<Value, String>> {
        let Value::List(args) = key else {
            return None;
        };
        let words: Vec<Olv> = args
            .iter()
            .map(|a| match a {
                Value::Native(h)
                    if std::ptr::eq(
                        h.0.as_any() as *const dyn std::any::Any as *const u8,
                        self as *const Self as *const u8,
                    ) =>
                {
                    NOT_GIVEN
                }
                a => enc(a.clone()),
            })
            .collect();
        let r = from_interpreter(|| self.call(&words));
        for w in words {
            olr_drop_heap(w);
        }
        Some(if r == ERR {
            Err(match take_pending_crossing() {
                InterpreterError::RuntimeError { message } => message,
                e => keep_callback_error(e),
            })
        } else {
            let v = dec(r);
            olr_drop_heap(r);
            Ok(v)
        })
    }
}

const HANDLE: &str = "__aot_h";

/// The olang function for a compiled one: the handle passed to an outer
/// lambda as `__h`, so the inner one (`(a, ..) => __h[[a, ..]]`) captures
/// it. The inner one has the compiled function's parameters by name, for a
/// call that names its arguments.
/// A parameter past `required` has a default in the compiled function: in
/// the bridge it defaults to the handle itself, which `index` reads as
/// "not given", so the compiled code fills in its own default.
fn lambda_for(parameters: &[&str], required: usize) -> Statement {
    let name = |n: &str| Expr::Identifier(n.to_string());
    let parameter = |n: &str, default_value| olang::ast::Parameter {
        name: n.to_string(),
        type_annotation: None,
        default_value,
    };
    let lambda = |parameters, body| Expr::Lambda {
        parameters,
        body: Box::new(body),
        return_type: None,
        line: olang::ast::SrcLine::default(),
    };
    let given = Expr::List(
        parameters
            .iter()
            .map(|p| name(p))
            .collect::<Vec<_>>()
            .into(),
    );
    let bridge = lambda(
        parameters
            .iter()
            .enumerate()
            .map(|(i, p)| parameter(p, (i >= required).then(|| name("__h"))))
            .collect(),
        Expr::Index {
            object: Box::new(name("__h")),
            index: Box::new(given),
        },
    );
    Statement::Expression(Expr::Call {
        callee: Box::new(lambda(vec![parameter("__h", None)], bridge)),
        arguments: vec![olang::ast::Argument::Positional(name(HANDLE))],
    })
}

/// The word for an argument the interpreter left out.
const NOT_GIVEN: Olv = 8;

/// A compiled function as a value: `code` is called with the captured
/// values (`captured`, `n` of them, copied) and the arguments. `shape` is
/// its name and its parameters', a line each: a string literal of the
/// binary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_closure(
    code: extern "C" fn(*const Olv, *const Olv, usize) -> Olv,
    captured: *const Olv,
    n: usize,
    arity: usize,
    required: usize,
    takes_first: i32,
    shape: *const c_char,
) -> Olv {
    let captured: Vec<Olv> = (0..n)
        .map(|i| olr_dup_heap(unsafe { *captured.add(i) }))
        .collect();
    let handle = Value::Native(NativeHandle::new(AotFn {
        code,
        captured,
        arity,
        takes_first: takes_first != 0,
    }));
    // The bridge is made once for each function by the interpreter (a
    // literal's address tells them apart); each closure after is a copy of
    // it holding its own handle.
    let key = (shape as usize, required);
    thread_local! {
        static BRIDGES: std::cell::RefCell<HashMap<(usize, usize), Value>> = std::cell::RefCell::new(HashMap::new());
    }
    if let Some(Value::Function(ref bridge)) = BRIDGES.with(|b| b.borrow().get(&key).cloned()) {
        let mut copy = (**bridge).clone();
        copy.closure = Arc::new(copy.closure.update("__h".to_string(), handle));
        // The VM compiles a function value for what it captured, so it
        // would compile every closure's bridge anew: 8 us for a call into C.
        // It leaves a function with a trait bound to the interpreter, and a
        // bound of no traits asks nothing.
        if has_loaded() && arity > 0 {
            copy.param_bounds = vec![(0, Vec::new())];
        }
        return enc(Value::Function(Arc::new(copy)));
    }
    let text = unsafe { CStr::from_ptr(shape) }.to_string_lossy();
    let mut names = text.split('\n');
    let name = names.next().filter(|name| !name.is_empty());
    let parameters: Vec<&str> = names.collect();
    let stmt = lambda_for(&parameters, required);
    let made = with_interp(|it| {
        it.define_variable(HANDLE.into(), handle);
        let r = it.eval_statement(&stmt);
        it.define_variable(HANDLE.into(), Value::Unit);
        r
    });
    let made = made.map(|bridge| match &bridge {
        Value::Function(f) => {
            let mut f = (**f).clone();
            f.name = name.map(str::to_string);
            Value::Function(Arc::new(f))
        }
        _ => bridge,
    });
    if let Ok(bridge @ Value::Function(_)) = &made {
        BRIDGES.with(|b| b.borrow_mut().insert(key, bridge.clone()));
    }
    result(made)
}

fn compiled(f: &Value) -> Option<NativeHandle> {
    if let Value::Function(func) = f
        && let Some(Value::Native(h)) = func.closure.get("__h")
        && h.0.as_any().downcast_ref::<AotFn>().is_some()
    {
        return Some(h.clone());
    }
    None
}

/// Call a function value with these arguments (borrowed).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_call(f: Olv, args: *const Olv, n: usize) -> Olv {
    let words = unsafe { std::slice::from_raw_parts(args, n) };
    // the callee where it lies: a copy of a builtin copies its name
    if let Some(callee) = peek(f) {
        if let Some(h) = compiled(callee) {
            let aot = h.0.as_any().downcast_ref::<AotFn>().unwrap();
            if aot.arity == n {
                return aot.call(words);
            }
        }
        if let Value::Builtin(b) = callee
            && let Some(answer) = direct_builtin(&b.name, words)
        {
            return answer;
        }
    }
    let callee = dec(f);
    count_call(&callee);
    let args: Vec<Value> = words.iter().map(|w| dec(*w)).collect();
    let answer = Needs::of(&callee, &args).run(|it| it.call_function(callee, args));
    called(answer, || (builtin_name(f), over_range(words)))
}

/// A call of `f` failed. Where the error is that a value is no function,
/// word it as the run does: by the callee's name if `f` is that value and
/// was written as one, else, in a function, that it happened in one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_name_callee(f: Olv, name: *const c_char, top: i32) {
    PENDING.with(|p| {
        let mut pending = p.borrow_mut();
        let Some(InterpreterError::TypeError { message }) = pending.as_mut() else {
            return;
        };
        if !message.starts_with("cannot call a") {
            return;
        }
        let callee = peek(f);
        let callable = matches!(callee, Some(Value::Function(_) | Value::Builtin(_)));
        // at a file's top level the run names the callee even where it is a
        // builtin given the value (`map(list, 5)`)
        if !name.is_null() && (top != 0 || !callable) {
            let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
            let kind = message
                .trim_start_matches("cannot call an ")
                .trim_start_matches("cannot call a ")
                .split(':')
                .next()
                .unwrap_or("value");
            *message = olang::ast::uncallable_message(&name, kind);
        } else if top == 0 {
            let (before, after) = IN_A_FUNCTION;
            *message = format!("{before}{message}{after}");
        }
        AS_TEXT.with(|text| *text.borrow_mut() = Some(message.clone()));
    })
}

/// The name of the builtin that `f` is.
fn builtin_name<'a>(f: Olv) -> Option<&'a str> {
    match peek(f) {
        Some(Value::Builtin(b)) => Some(&b.name),
        _ => None,
    }
}

fn over_range(words: &[Olv]) -> bool {
    words
        .first()
        .is_some_and(|first| matches!(peek(*first), Some(Value::Range { .. })))
}

/// The `chan`, `cell` and `str` builtins, called straight into their
/// module as the interpreter's dispatch ends up doing, without the walk
/// through it. None of them is behind a capability, and a compiled
/// program has no timeline attached; inside a simulated world (where
/// `chan` is the world's) everything takes the interpreter's way.
fn direct_builtin(name: &str, words: &[Olv]) -> Option<Olv> {
    let Some((module, function)) = name.split_once('.') else {
        return direct_unprefixed(name, words);
    };
    if !matches!(module, "chan" | "cell" | "str") || function == "update" || olang::sim::in_world()
    {
        return None;
    }
    let args: Vec<Value> = words.iter().map(|w| dec(*w)).collect();
    Some(match module {
        "chan" => result(
            olang::stdlib::chan::call_chan_function(function, args)
                .map_err(|e| InterpreterError::runtime(e.to_string())),
        ),
        "str" => result(
            olang::stdlib::string::call_string_function(function, args)
                .map_err(|e| InterpreterError::runtime(e.to_string())),
        ),
        _ => called(
            with_interp(|it| olang::stdlib::cell::call_cell_function(function, args, it)),
            || (Some(name), false),
        ),
    })
}

/// The builtins with no module prefix (`len`, `map_get`, `fold`, ...),
/// called at the last step of olang's dispatch. The gates before it do
/// nothing for these: none is behind a capability or recorded, a compiled
/// program runs no expansion, no profiler and no timeline, and a
/// simulated world takes the interpreter's way. `attempt` is answered
/// before that step, so it does too; a struct written through a map
/// builtin is checked as `BuiltinFunctions::call` checks it.
fn direct_unprefixed(name: &str, words: &[Olv]) -> Option<Olv> {
    if let Some(answer) = Known::of(name).and_then(|known| borrowed_builtin(known, words)) {
        return Some(answer);
    }
    if !unprefixed_goes_direct(name) {
        return None;
    }
    let args: Vec<Value> = words.iter().map(|w| dec(*w)).collect();
    if let Some(answer) = compiled_loop(name, &args) {
        return Some(called(answer, || (Some(name), over_range(words))));
    }
    if counting() && matches!(name, "map" | "filter" | "fold") {
        let shape = args
            .iter()
            .map(|a| match a {
                Value::Function(f) if f.closure.get("__h").is_some() => {
                    match f.closure.get("__h") {
                        Some(Value::Native(h)) => match h.0.as_any().downcast_ref::<AotFn>() {
                            Some(a) if a.arity == 1 => "compiled1",
                            Some(a) if a.arity == 2 => "compiled2",
                            Some(_) => "compiledN",
                            None => "h-not-aot",
                        },
                        _ => "h-other",
                    }
                }
                Value::Function(_) => "olang-fn",
                v => {
                    if matches!(v, Value::List(_)) {
                        "list"
                    } else {
                        "other"
                    }
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        count_name(&format!("{name}({shape})"));
    }
    Some(call_unprefixed(name, args))
}

/// `map_set(target, key, value)` on a map or a record and a String key:
/// in place when `target` is its map's only owner. A key already there
/// stays, so only a new one is copied. Any other call is given back for
/// the engine to answer.
fn set_key(mut target: Value, key: Olv, value: Olv) -> Result<Olv, Value> {
    let Some(Value::String(key)) = peek(key) else {
        return Err(target);
    };
    if olang::sim::in_world() {
        return Err(target);
    }
    let Some(fields) = target.record_fields_mut() else {
        return Err(target);
    };
    match fields.get_mut(key.as_str()) {
        Some(slot) => *slot = dec(value),
        None => {
            fields.insert(key.as_str().to_string(), dec(value));
        }
    }
    if let Value::Struct { .. } = &target
        && let Err(e) = with_interp(|it| it.check_struct_write("map_set", &target))
    {
        return Ok(fail(e));
    }
    Ok(enc(target))
}

/// The builtins answered by `borrowed_builtin`. The compiler writes a call
/// of one, by a name nothing rebinds, as its number here
/// (`KNOWN_BUILTINS` in olang-aot/src/boxed.rs has them in this order), so
/// the call does not look the name up.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Known {
    MapGet,
    MapHasKey,
    Len,
    First,
    Last,
    MapSet,
    ToString,
    Spread,
    TypeOf,
    Show,
    Contains,
    ToFloat,
    Max,
    MapGetOr,
    UnwrapOr,
    MapLen,
}

const KNOWN: [(&str, Known); 16] = [
    ("map_get", Known::MapGet),
    ("map_has_key", Known::MapHasKey),
    ("len", Known::Len),
    ("first", Known::First),
    ("last", Known::Last),
    ("map_set", Known::MapSet),
    ("to_string", Known::ToString),
    ("__spread", Known::Spread),
    ("typeof", Known::TypeOf),
    ("show", Known::Show),
    ("contains", Known::Contains),
    ("to_float", Known::ToFloat),
    ("max", Known::Max),
    ("map_get_or", Known::MapGetOr),
    ("unwrap_or", Known::UnwrapOr),
    ("map_len", Known::MapLen),
];

impl Known {
    fn of(name: &str) -> Option<Known> {
        KNOWN
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, known)| *known)
    }
}

/// `olr_call` of the builtin `KNOWN[known]`, which `f` is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_call_known(known: i32, f: Olv, args: *const Olv, n: usize) -> Olv {
    let words = unsafe { std::slice::from_raw_parts(args, n) };
    if matches!(peek(f), Some(Value::Builtin(_)))
        && let Some((_, known)) = KNOWN.get(known as usize)
        && let Some(answer) = borrowed_builtin(*known, words)
    {
        return answer;
    }
    unsafe { olr_call(f, args, n) }
}

/// The name of `v`'s kind as `typeof` gives it: one String for each of the
/// common kinds, made once and shared.
fn kind_word(v: Olv) -> Option<Olv> {
    static WORDS: [std::sync::OnceLock<Olv>; 8] = [const { std::sync::OnceLock::new() }; 8];
    let (at, name) = match peek(v) {
        None if v & 1 == 1 => (0, "Int"),
        None if v == UNIT => (1, "Unit"),
        None => (2, "Bool"),
        Some(Value::Integer(_)) => (0, "Int"),
        Some(Value::Float(_)) => (3, "Float"),
        Some(Value::String(_)) => (4, "String"),
        Some(Value::List(_)) => (5, "List"),
        Some(Value::Map(_)) => (6, "Map"),
        Some(Value::Tuple(_)) => (7, "Tuple"),
        Some(Value::Struct { type_name, .. }) => {
            return Some(enc(Value::String(Arc::new(type_name.to_string()))));
        }
        _ => return None,
    };
    let word = *WORDS[at].get_or_init(|| enc(Value::String(Arc::new(name.to_string()))));
    Some(olr_dup_heap(word))
}

/// The text of a number, a Bool or `()`, which `show` and `to_string` give
/// alike.
fn scalar_text(v: Olv) -> Option<Olv> {
    match peek(v) {
        None | Some(Value::Integer(_) | Value::Float(_)) => {
            Some(enc(Value::String(Arc::new(dec(v).to_string()))))
        }
        _ => None,
    }
}

/// The builtins boxed code calls most, on the kinds it calls them with,
/// answered from the arguments where they lie: no copy of them, no list
/// of them, no interpreter. Any other kind, and so every error, is the
/// engine's (None), as is everything inside a simulated world.
fn borrowed_builtin(known: Known, words: &[Olv]) -> Option<Olv> {
    if olang::sim::in_world() {
        return None;
    }
    let fields_of = |w: Olv| match peek(w) {
        Some(Value::Map(m)) => Some(m.as_ref()),
        Some(Value::Struct { fields, .. }) => Some(&**fields),
        _ => None,
    };
    let text_of = |w: Olv| match peek(w) {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    };
    match (known, words) {
        (Known::MapGet, &[UNIT, _]) => Some(UNIT),
        (Known::MapGet, &[map, key]) => {
            let key = text_of(key)?;
            let found = match peek(map)? {
                Value::Map(m) => m.get(key).cloned(),
                // one field read where it is, when the VM made the struct
                Value::Struct { fields, .. } => fields.get_value(key),
                _ => return None,
            };
            Some(found.map_or(UNIT, enc))
        }
        (Known::MapHasKey, &[map, key]) => {
            Some(bool_olv(fields_of(map)?.contains_key(text_of(key)?)))
        }
        (Known::Len, &[of]) => match peek(of)? {
            Value::List(items) | Value::Tuple(items) => {
                Some(enc(Value::Integer(items.len() as i64)))
            }
            Value::String(s) => Some(enc(Value::Integer(s.chars().count() as i64))),
            _ => None,
        },
        (Known::First | Known::Last, &[of]) => match peek(of)? {
            Value::List(items) | Value::Tuple(items) => {
                let item = if known == Known::First {
                    items.first()
                } else {
                    items.last()
                };
                Some(item.map_or(UNIT, |v| enc(v.clone())))
            }
            _ => None,
        },
        (Known::MapSet, &[target, key, value]) => {
            fields_of(target)?;
            set_key(dec(target), key, value).ok()
        }
        // a string is its own text: the same word again
        (Known::ToString | Known::Show, &[of]) if text_of(of).is_some() => Some(olr_dup_heap(of)),
        (Known::ToString | Known::Show, &[of]) => scalar_text(of),
        (Known::TypeOf, &[of]) => kind_word(of),
        (Known::ToFloat, &[of]) => match peek(of) {
            Some(Value::Float(_)) => Some(olr_dup_heap(of)),
            None if of & 1 == 1 => Some(enc(Value::Float(((of as i64) >> 1) as f64))),
            _ => None,
        },
        // two numbers; the first where they are equal, as the engine keeps
        // the best it has
        (Known::Max, &[a, b]) => {
            let number = |w: Olv| w & 1 == 1 || matches!(peek(w), Some(Value::Float(_)));
            if !number(a) || !number(b) {
                return None;
            }
            let order = if a & b & 1 == 1 {
                (b as i64).cmp(&(a as i64))
            } else {
                olang::interpreter::value_ordering(&dec(b), &dec(a)).ok()?
            };
            Some(olr_dup_heap(if order.is_gt() { b } else { a }))
        }
        // a short list, looked through in order; an item that cannot be
        // compared is the engine's error
        (Known::Contains, &[list, item]) => {
            let Some(Value::List(items)) = peek(list) else {
                return None;
            };
            if items.len() > 256 {
                return None;
            }
            let small;
            let item = match peek(item) {
                Some(item) => item,
                None => {
                    small = dec(item);
                    &small
                }
            };
            for held in items.iter() {
                if olang::interpreter::search_eq(held, item).ok()? {
                    return Some(TRUE);
                }
            }
            Some(FALSE)
        }
        (Known::MapGetOr, &[UNIT, _, default]) => Some(olr_dup_heap(default)),
        (Known::MapGetOr, &[map, key, default]) => {
            let key = text_of(key)?;
            let found = match peek(map)? {
                Value::Map(m) => m.get(key).cloned(),
                Value::Struct { fields, .. } => fields.get_value(key),
                _ => return None,
            };
            Some(match found {
                None | Some(Value::Unit) => olr_dup_heap(default),
                Some(present) => enc(present),
            })
        }
        (Known::UnwrapOr, &[of, default]) => match peek(of)? {
            Value::Ok(inner) => Some(enc((**inner).clone())),
            Value::Err(_) => Some(olr_dup_heap(default)),
            _ => None,
        },
        (Known::MapLen, &[of]) => Some(enc(Value::Integer(fields_of(of)?.len() as i64))),
        (Known::Spread, &[base, first, ref rest @ ..]) => {
            // `{ ...r, f: v }` is `__spread({}, r, { f: v })`: r's map
            // copied whole (its table as it is, no key hashed again), then
            // the other parts written over it, as the engine does one
            // field at a time from an empty map
            if !fields_of(base)?.is_empty() {
                return None;
            }
            let first = fields_of(first)?;
            let rest: Vec<&olang::ast::ValueMap> =
                rest.iter().map(|w| fields_of(*w)).collect::<Option<_>>()?;
            let mut fields = first.clone();
            for part in rest {
                for (key, value) in part.iter() {
                    // a field written over keeps the key it has
                    match fields.get_mut(key) {
                        Some(slot) => *slot = value.clone(),
                        None => {
                            fields.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            Some(enc(match peek(base)? {
                Value::Struct { type_name, .. } => Value::Struct {
                    type_name: type_name.clone(),
                    fields: Arc::new(fields).into(),
                },
                _ => Value::Map(Arc::new(fields)),
            }))
        }
        _ => None,
    }
}

/// The compiled function in `f` when it takes exactly `arity` arguments.
fn compiled_of_arity(f: &Value, arity: usize) -> Option<NativeHandle> {
    let h = compiled(f)?;
    (h.0.as_any().downcast_ref::<AotFn>()?.arity == arity).then_some(h)
}

/// Call a compiled function with values, as the interpreter calls an
/// olang function (an error comes back as it was raised).
fn call_compiled(h: &NativeHandle, args: &[&Value]) -> Result<Value, InterpreterError> {
    let aot = h.0.as_any().downcast_ref::<AotFn>().expect("compiled");
    let mut held = [UNIT; 2];
    let words = &mut held[..args.len()];
    for (word, arg) in words.iter_mut().zip(args) {
        *word = enc((*arg).clone());
    }
    let r = aot.call(words);
    for w in words {
        olr_drop_heap(*w);
    }
    compiled_answer(r)
}

/// `call_compiled` with the first argument handed over to a compiled
/// function that takes it (`AotFn::takes_first`).
fn call_compiled_handing(
    h: &NativeHandle,
    first: Value,
    second: &Value,
) -> Result<Value, InterpreterError> {
    let aot = h.0.as_any().downcast_ref::<AotFn>().expect("compiled");
    let words = [enc(first), enc(second.clone())];
    let r = (aot.code)(aot.captured.as_ptr(), words.as_ptr(), words.len() | HAND0);
    olr_drop_heap(words[1]);
    compiled_answer(r)
}

/// What a compiled function answered, as a value or the error it raised.
fn compiled_answer(r: Olv) -> Result<Value, InterpreterError> {
    if r == ERR {
        // the error as raised, as a call of an olang function keeps it,
        // with its frames
        return Err(take_pending_crossing());
    }
    let v = dec(r);
    olr_drop_heap(r);
    Ok(v)
}

/// `map`, `filter` and `fold` over a list (and `fold` over a range) with a
/// compiled function: the loop the interpreter's builtin runs for a
/// function it cannot hand to another tier, calling the compiled code
/// straight instead of through its bridge. Anything else (`map` over a
/// range, an olang function) is the builtin's.
fn compiled_loop(name: &str, args: &[Value]) -> Option<Result<Value, InterpreterError>> {
    match (name, args) {
        ("map", [Value::List(items), f]) => {
            let h = compiled_of_arity(f, 1)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match call_compiled(&h, &[item]) {
                    Ok(v) => out.push(v),
                    Err(e) => return Some(Err(e)),
                }
            }
            Some(Ok(Value::List(out.into())))
        }
        ("filter", [Value::List(items), f]) => {
            let h = compiled_of_arity(f, 1)?;
            let mut out = Vec::new();
            for item in items.iter() {
                match call_compiled(&h, &[item]) {
                    Ok(Value::Boolean(true)) => out.push(item.clone()),
                    Ok(_) => {}
                    Err(e) => return Some(Err(e)),
                }
            }
            Some(Ok(Value::List(out.into())))
        }
        ("fold", [Value::List(items), init, f]) => {
            let h = compiled_of_arity(f, 2)?;
            let mut acc = init.clone();
            let takes_first =
                h.0.as_any()
                    .downcast_ref::<AotFn>()
                    .is_some_and(|a| a.takes_first);
            for item in items.iter() {
                // the accumulator handed over: nothing here holds it while
                // the step runs, so `map_set(acc, ...)` writes it in place
                let step = if takes_first {
                    call_compiled_handing(&h, std::mem::replace(&mut acc, Value::Unit), item)
                } else {
                    call_compiled(&h, &[&acc, item])
                };
                match step {
                    Ok(v) => acc = v,
                    Err(e) => return Some(Err(e)),
                }
            }
            Some(Ok(acc))
        }
        (
            "fold",
            [
                Value::Range {
                    start,
                    end,
                    inclusive,
                },
                init,
                f,
            ],
        ) => {
            // the interpreter's own loop over the integers, with the
            // accumulator handed over as for a list
            let h = compiled_of_arity(f, 2)?;
            let end = if *inclusive {
                end.saturating_add(1)
            } else {
                *end
            };
            let mut acc = init.clone();
            let takes_first =
                h.0.as_any()
                    .downcast_ref::<AotFn>()
                    .is_some_and(|a| a.takes_first);
            let mut n = *start;
            while n < end {
                let item = Value::Integer(n);
                let step = if takes_first {
                    call_compiled_handing(&h, std::mem::replace(&mut acc, Value::Unit), &item)
                } else {
                    call_compiled(&h, &[&acc, &item])
                };
                match step {
                    Ok(v) => acc = v,
                    Err(e) => return Some(Err(e)),
                }
                n += 1;
            }
            Some(Ok(acc))
        }
        _ => None,
    }
}

fn unprefixed_goes_direct(name: &str) -> bool {
    if name == "attempt" || olang::sim::in_world() {
        return false;
    }
    // what a name does never changes, and finding it out compares the name
    // with every module's: once for each name
    thread_local! {
        // a ValueMap for its hasher: this is asked at every such call
        static PURE: RefCell<olang::ast::ValueMap> = RefCell::new(Default::default());
    }
    PURE.with(|pure| {
        if let Some(Value::Boolean(known)) = pure.borrow().get(name) {
            return *known;
        }
        let effects = olang::effects::classify(name);
        let answer = effects.cap.is_none() && !effects.recorded;
        pure.borrow_mut()
            .insert(name.to_string(), Value::Boolean(answer));
        answer
    })
}

fn call_unprefixed(name: &str, args: Vec<Value>) -> Olv {
    let over_range = matches!(args.first(), Some(Value::Range { .. }));
    thread_local! {
        // the builtins' table, as each interpreter keeps one
        static BUILTINS: olang::builtin::BuiltinFunctions = olang::builtin::BuiltinFunctions::new();
    }
    let needs = if has_loaded() && args.iter().any(is_loaded) {
        Needs::Tier { loaded: false }
    } else {
        Needs::Plain
    };
    let answer = needs.run(|it| {
        let value = BUILTINS.with(|builtins| {
            olang::builtin::BuiltinFunctions::call_unprefixed(builtins, name, args, it)
        })?;
        if matches!(name, "map_set" | "map_merge" | "map_set_in" | "map_update")
            && let Value::Struct { .. } = &value
        {
            it.check_struct_write(name, &value)?;
        }
        Ok(value)
    });
    called(answer, || (Some(name), over_range))
}

static CALL_COUNTS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// With OLANG_AOT_COUNT set, tallies the builtins called through the
/// interpreter; olr_exit prints the tally.
fn count_call(callee: &Value) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| {
        let on = std::env::var_os("OLANG_AOT_COUNT").is_some();
        if on {
            // a window program rarely reaches olr_exit: print as it goes
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    print_call_counts();
                }
            });
        }
        on
    }) {
        return;
    }
    let name = match callee {
        Value::Builtin(b) => b.name.to_string(),
        Value::Function(_) => "<function>".to_string(),
        _ => "<other>".to_string(),
    };
    *CALL_COUNTS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .entry(name)
        .or_insert(0) += 1;
}

fn count_site(site_id: i64) {
    if counting() {
        count_name(&format!("site {site_id}"));
    }
}

/// Whether OLANG_AOT_COUNT is set.
fn counting() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("OLANG_AOT_COUNT").is_some())
}

fn count_name(name: &str) {
    if !counting() {
        return;
    }
    *CALL_COUNTS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .entry(name.to_string())
        .or_insert(0) += 1;
}

/// Prints the tally count_call kept, most called first.
pub fn print_call_counts() {
    if let Some(counts) = CALL_COUNTS.lock().unwrap().as_ref() {
        let mut rows: Vec<_> = counts.iter().collect();
        rows.sort_by(|a, b| b.1.cmp(a.1));
        for (name, n) in rows.iter().take(60) {
            eprintln!("[aot calls] {n:>10} {name}");
        }
    }
}

/// Call a function value whose first argument (`args[0]`, owned) is
/// moved in: when nothing else holds it, the callee gets the value
/// itself, so a builtin such as `map_set` changes it in place.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_call_move(f: Olv, args: *const Olv, n: usize) -> Olv {
    let words = unsafe { std::slice::from_raw_parts(args, n) };
    let first = words[0];
    // a value handed over twice (a slot moved and read again) is a 0
    // word here: an error of the compiler's, raised, never dereferenced
    if first == ERR || f == ERR {
        return fail_msg("internal error in olang-aot: a value was handed over after it moved");
    }
    let builtin = match peek(f) {
        Some(Value::Builtin(b)) if !b.name.contains('.') => Some(&b.name),
        _ => None,
    };
    // `map_set` wants the value itself, to change it in place; the others
    // answered from where the arguments lie only read it
    if let Some(name) = builtin
        && *name != "map_set"
        && let Some(answer) = Known::of(name).and_then(|known| borrowed_builtin(known, words))
    {
        olr_drop_heap(first);
        return answer;
    }
    let moved = if is_heap(first) {
        let held = unsafe { Arc::from_raw(first as *const Value) };
        Arc::try_unwrap(held).unwrap_or_else(|shared| (*shared).clone())
    } else {
        dec(first)
    };
    let moved = match (builtin, &words[1..]) {
        (Some(name), &[key, value]) if *name == "map_set" => match set_key(moved, key, value) {
            Ok(answer) => return answer,
            Err(unchanged) => unchanged,
        },
        _ => moved,
    };
    let mut values = Vec::with_capacity(n);
    values.push(moved);
    values.extend(words[1..].iter().map(|w| dec(*w)));
    if let Some(name) = builtin
        && unprefixed_goes_direct(name)
    {
        let over_range = matches!(values[0], Value::Range { .. });
        if let Some(answer) = compiled_loop(name, &values) {
            return called(answer, || (Some(name), over_range));
        }
        return call_unprefixed(name, values);
    }
    let callee = dec(f);
    let answer = Needs::of(&callee, &values).run(|it| it.call_function(callee, values));
    called(answer, || (builtin_name(f), false))
}

/// Call with named arguments too: `names` and `named` (n_named each).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_call_named(
    f: Olv,
    args: *const Olv,
    n: usize,
    names: *const *const c_char,
    named: *const Olv,
    n_named: usize,
) -> Olv {
    let callee = dec(f);
    let pos: Vec<Value> = (0..n).map(|i| dec(unsafe { *args.add(i) })).collect();
    let named: Vec<(String, Value)> = (0..n_named)
        .map(|i| unsafe {
            (
                CStr::from_ptr(*names.add(i)).to_string_lossy().into_owned(),
                dec(*named.add(i)),
            )
        })
        .collect();
    if let Some(i) =
        (1..named.len()).find(|&i| named[..i].iter().any(|(name, _)| *name == named[i].0))
    {
        return fail_msg(format!("Duplicate named argument: {}", named[i].0));
    }
    let over_range = matches!(pos.first(), Some(Value::Range { .. }));
    let answer = Needs::of(&callee, &pos).run(|it| it.call_value_named(callee, pos, named));
    called(answer, || (builtin_name(f), over_range))
}

/// A name the interpreter knows (a builtin, a stdlib module, a member of
/// one, a declared type or variant), as `site` evaluates it.
#[unsafe(no_mangle)]
pub extern "C" fn olr_global(site_id: i64) -> Olv {
    result(eval_site(&site(site_id), &[]))
}

/// Keep the C side's captured-values pointer type opaque to it.
#[unsafe(no_mangle)]
pub extern "C" fn olr_nop(_: *mut c_void) {}

// ------------------------------------------------------------- the rest

/// `-x` past the C fast path: a Float here, anything else as the site.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_neg(site_id: i64, a: Olv) -> Olv {
    if let Some(Value::Float(f)) = peek(a) {
        return enc(Value::Float(-f));
    }
    unsafe { olr_eval(site_id, &a, 1) }
}

fn int_float_eq(i: i64, f: f64) -> bool {
    f.fract() == 0.0
        && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f)
        && f as i64 == i
}

// ------------------------------------------------------------ annotations
// A compiled function's declared parameter and return types, checked as
// the interpreter checks them on a call (FieldTypeCheck::check_value). A
// failure is raised by the interpreter itself, so its message is the one
// `olang run` gives.

struct Checks {
    param_checks: Vec<Option<olang::ast::FieldTypeCheck>>,
    ret_check: Option<olang::ast::FieldTypeCheck>,
    /// Trait bounds (`<T: Show>`): checked by the interpreter, on a
    /// function of the same parameters and bounds called with the
    /// arguments, as only it knows which types implement what.
    bounds: Option<Site>,
}

/// A function's annotations as it declares them, read again from the JSON
/// when a check fails: only the error needs them.
struct Declared {
    name: String,
    params: Vec<olang::ast::Parameter>,
    type_params: Vec<String>,
    ret: Option<olang::ast::TypeAnnotation>,
    bounds: Vec<(String, Vec<String>)>,
}

/// One function's checks: the JSON in the binary, and what it says once
/// the function is first called. A large program declares tens of
/// thousands of these and a run calls a part of them.
struct LazyChecks {
    json: &'static CStr,
    made: OnceLock<Checks>,
}

impl LazyChecks {
    fn declared(&self) -> Declared {
        let mut d: serde_json::Value =
            serde_json::from_str(&self.json.to_string_lossy()).expect("checks parse");
        Declared {
            name: d["name"].as_str().unwrap_or("<lambda>").to_string(),
            params: serde_json::from_value(d["params"].take()).expect("parameters parse"),
            type_params: serde_json::from_value(d["tparams"].take())
                .expect("type parameters parse"),
            ret: serde_json::from_value(d["ret"].take()).expect("return type parses"),
            bounds: serde_json::from_value(d["bounds"].take()).unwrap_or_default(),
        }
    }

    fn get(&self) -> &Checks {
        self.made.get_or_init(|| make_checks(self.declared()))
    }
}

/// Each lives as long as the program: a check borrows its own.
static CHECKS: RwLock<Vec<&'static LazyChecks>> = RwLock::new(Vec::new());

/// Register a function's annotations (JSON, a string literal of the
/// binary); their number for `olr_check_args` and the others.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_checks(json: *const c_char) -> i64 {
    let json: &'static CStr = unsafe { CStr::from_ptr(json) };
    let mut all = CHECKS.write().unwrap();
    all.push(Box::leak(Box::new(LazyChecks {
        json,
        made: OnceLock::new(),
    })));
    (all.len() - 1) as i64
}

fn make_checks(d: Declared) -> Checks {
    let Declared {
        name,
        params,
        type_params,
        ret,
        bounds,
    } = d;
    let param_checks = olang::ast::param_checks_of(&params, &type_params);
    let ret_check = olang::ast::return_check_of(ret.as_ref(), &type_params);
    let bounds = (!bounds.is_empty()).then(|| {
        let arguments = (0..params.len())
            .map(|i| olang::ast::Argument::Positional(Expr::Identifier(operand(i))))
            .collect();
        let arity = params.len();
        let decl = olang::ast::FunctionDecl {
            name: name.clone(),
            name_span: None,
            type_params,
            type_param_bounds: bounds,
            parameters: without_defaults(params),
            return_type: None,
            body: unit_expr(),
        };
        Site::of(
            Expr::Block(vec![
                Statement::FunctionDecl(decl),
                Statement::Expression(Expr::Call {
                    callee: Box::new(Expr::Identifier(name)),
                    arguments,
                }),
            ]),
            arity,
        )
    });
    Checks {
        param_checks,
        ret_check,
        bounds,
    }
}

/// The parameters with each default's expression left out: that there is
/// one is all an arity or type error says.
fn without_defaults(params: Vec<olang::ast::Parameter>) -> Vec<olang::ast::Parameter> {
    params
        .into_iter()
        .map(|p| olang::ast::Parameter {
            default_value: p.default_value.map(|_| unit_expr()),
            ..p
        })
        .collect()
}

fn passes(check: &olang::ast::FieldTypeCheck, v: &Value) -> bool {
    use olang::ast::FieldTypeCheck as C;
    match (check, v) {
        (C::Int, Value::Integer(_))
        | (C::Float, Value::Float(_))
        | (C::Bool, Value::Boolean(_))
        | (C::String, Value::String(_))
        | (C::List, Value::List(_))
        | (C::Map, Value::Map(_))
        | (C::Unit, Value::Unit) => return true,
        _ => {}
    }
    // the interpreter's view of the value (Interpreter::value_view)
    let payload = match v {
        Value::Ok(p) => Some((true, p.type_name())),
        Value::Err(p) => Some((false, p.type_name())),
        _ => None,
    };
    let arity = match v {
        Value::Function(f) => Some((
            f.parameters
                .iter()
                .filter(|p| p.default_value.is_none())
                .count(),
            f.parameters.len(),
        )),
        _ => None,
    };
    let scalar = olang::interpreter::Interpreter::scalar_view(v);
    check
        .check_value(
            &v.type_name(),
            payload.as_ref().map(|(o, p)| (*o, p.as_str())),
            arity,
            scalar,
        )
        .is_none()
}

fn unit_expr() -> Expr {
    Expr::Tuple(Arc::new(Vec::new()))
}

/// Raise the interpreter's own error: a function of the same name and
/// annotations, declared in a block and called with these values.
fn raise_through_interpreter(
    name: &str,
    type_params: Vec<String>,
    params: Vec<olang::ast::Parameter>,
    ret: Option<olang::ast::TypeAnnotation>,
    body: Expr,
    args: Vec<Value>,
    call_args: usize,
) -> Olv {
    let arguments = (0..call_args)
        .map(|i| olang::ast::Argument::Positional(Expr::Identifier(operand(i))))
        .collect();
    let call = if name == "<lambda>" {
        Expr::Call {
            callee: Box::new(Expr::Lambda {
                parameters: params,
                body: Box::new(body),
                return_type: ret,
                line: Default::default(),
            }),
            arguments,
        }
    } else {
        let decl = olang::ast::FunctionDecl {
            name: name.to_string(),
            name_span: None,
            type_params,
            type_param_bounds: Vec::new(),
            parameters: params,
            return_type: ret,
            body,
        };
        Expr::Block(vec![
            Statement::FunctionDecl(decl),
            Statement::Expression(Expr::Call {
                callee: Box::new(Expr::Identifier(name.to_string())),
                arguments,
            }),
        ])
    };
    let site = Site::of(call, args.len());
    match eval_site(&site, &args) {
        Err(e) => fail(e),
        // the interpreter let it pass after all: say so plainly
        Ok(_) => fail(InterpreterError::TypeError {
            message: format!("{name}: a declared type refused a value"),
        }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_check_args(id: i64, args: *const Olv, n: usize) -> i32 {
    let checks = CHECKS.read().unwrap()[id as usize];
    let c = checks.get();
    let words = unsafe { std::slice::from_raw_parts(args, n) };
    for (j, check) in c.param_checks.iter().enumerate() {
        let (Some(check), Some(&w)) = (check, words.get(j)) else {
            continue;
        };
        if w == NOT_GIVEN {
            continue;
        }
        let ok = match peek(w) {
            Some(v) => passes(check, v),
            None => passes(check, &dec(w)),
        };
        if !ok {
            // the given arguments, up to the first left out
            let given: Vec<Value> = words
                .iter()
                .take_while(|w| **w != NOT_GIVEN)
                .map(|w| dec(*w))
                .collect();
            let d = checks.declared();
            let n = given.len();
            raise_through_interpreter(
                &d.name,
                d.type_params,
                without_defaults(d.params),
                None,
                unit_expr(),
                given,
                n,
            );
            ARGS_REFUSED.set(true);
            return 0;
        }
    }
    if let Some(site) = &c.bounds
        && words.len() == site.arity
        && !words.contains(&NOT_GIVEN)
    {
        let given: Vec<Value> = words.iter().map(|w| dec(*w)).collect();
        if let Err(e) = eval_site(site, &given) {
            fail(e);
            ARGS_REFUSED.set(true);
            return 0;
        }
    }
    1
}

/// `let x: T = v`: `v` checked against the one parameter check `id` holds;
/// on a failure the interpreter runs `site` (that `let` of `__e0`), so the
/// error is its own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_check_value(id: i64, site_id: i64, v: Olv) -> i32 {
    let checks = CHECKS.read().unwrap()[id as usize];
    let c = checks.get();
    let Some(Some(check)) = c.param_checks.first() else {
        return 1;
    };
    let ok = match peek(v) {
        Some(x) => passes(check, x),
        None => passes(check, &dec(v)),
    };
    if ok {
        return 1;
    }
    match eval_site(&site(site_id), &[dec(v)]) {
        Err(e) => {
            fail(e);
            0
        }
        // the interpreter takes it after all
        Ok(_) => 1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_check_ret(id: i64, r: Olv) -> i32 {
    let checks = CHECKS.read().unwrap()[id as usize];
    let c = checks.get();
    let Some(check) = &c.ret_check else {
        return 1;
    };
    let ok = match peek(r) {
        Some(v) => passes(check, v),
        None => passes(check, &dec(r)),
    };
    if ok {
        return 1;
    }
    let d = checks.declared();
    raise_through_interpreter(
        &d.name,
        d.type_params,
        Vec::new(),
        d.ret,
        Expr::Identifier(operand(0)),
        vec![dec(r)],
        0,
    );
    0
}

// ------------------------------------------------------------ literals

fn keyed_values(keys: *const *const c_char, vals: *const Olv, n: usize) -> olang::ast::ValueMap {
    let mut fields = olang::ast::ValueMap::default();
    for i in 0..n {
        let key = unsafe { CStr::from_ptr(*keys.add(i)) }
            .to_string_lossy()
            .into_owned();
        fields.insert(key, dec(unsafe { *vals.add(i) }));
    }
    fields
}

/// An anonymous record's type name.
fn record_name() -> olang::ast::TypeName {
    thread_local! {
        static OBJECT: olang::ast::TypeName = "Object".into();
    }
    OBJECT.with(|name| name.clone())
}

/// The fields of a literal with these keys: a copy of the map its first
/// use made (`slot` keeps it), values put in place by position, so no key
/// is hashed or checked again.
fn shaped_values(
    slot: *mut *mut c_void,
    keys: *const *const c_char,
    vals: *const Olv,
    n: usize,
) -> olang::ast::ValueMap {
    use std::sync::atomic::{AtomicPtr, Ordering};
    let slot = unsafe {
        AtomicPtr::<olang::ast::ValueMap>::from_ptr(slot as *mut *mut olang::ast::ValueMap)
    };
    let mut template = slot.load(Ordering::Acquire);
    if template.is_null() {
        let mut made = olang::ast::ValueMap::with_capacity_and_hasher(n, Default::default());
        for i in 0..n {
            let key = unsafe { CStr::from_ptr(*keys.add(i)) }
                .to_string_lossy()
                .into_owned();
            made.insert(key, Value::Unit);
        }
        let fresh = Box::into_raw(Box::new(made));
        template = match slot.compare_exchange(
            std::ptr::null_mut(),
            fresh,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => fresh,
            Err(other) => {
                drop(unsafe { Box::from_raw(fresh) });
                other
            }
        };
    }
    let template = unsafe { &*template };
    if template.len() != n {
        // a key written twice: the later value wins, as insert gives
        return keyed_values(keys, vals, n);
    }
    let mut fields = template.clone();
    for i in 0..n {
        if let Some((_, v)) = fields.get_index_mut(i) {
            *v = dec(unsafe { *vals.add(i) });
        }
    }
    fields
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_record_shaped(
    slot: *mut *mut c_void,
    keys: *const *const c_char,
    vals: *const Olv,
    n: usize,
) -> Olv {
    enc(Value::Struct {
        type_name: record_name(),
        fields: Arc::new(shaped_values(slot, keys, vals, n)).into(),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_map_of_shaped(
    slot: *mut *mut c_void,
    keys: *const *const c_char,
    vals: *const Olv,
    n: usize,
) -> Olv {
    enc(Value::Map(Arc::new(shaped_values(slot, keys, vals, n))))
}

/// `{ a: x, b: y }`: an anonymous record, as the interpreter makes one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_record(keys: *const *const c_char, vals: *const Olv, n: usize) -> Olv {
    enc(Value::Struct {
        type_name: record_name(),
        fields: Arc::new(keyed_values(keys, vals, n)).into(),
    })
}

/// A compiled module as a value: the `Module` struct `use` makes in the
/// interpreter, of what the module shares.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_module(keys: *const *const c_char, vals: *const Olv, n: usize) -> Olv {
    enc(Value::Struct {
        type_name: "Module".into(),
        fields: Arc::new(keyed_values(keys, vals, n)).into(),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_module_shaped(
    slot: *mut *mut c_void,
    keys: *const *const c_char,
    vals: *const Olv,
    n: usize,
) -> Olv {
    enc(Value::Struct {
        type_name: "Module".into(),
        fields: Arc::new(shaped_values(slot, keys, vals, n)).into(),
    })
}

/// `#{ "a": x }` with string keys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_map_of(keys: *const *const c_char, vals: *const Olv, n: usize) -> Olv {
    enc(Value::Map(Arc::new(keyed_values(keys, vals, n))))
}

// ------------------------------------------------------------ patterns
// The tests of `match` patterns compiled natively, as the interpreter's
// matcher (interpreter/patterns.rs) does them. The parts go to `out`,
// owned, only when the test passes.

/// `Ok(p)` (which 0) or `Err(p)` (1): its inner value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_pat_ok(v: Olv, which: i32, out: *mut Olv) -> i32 {
    let inner = match (peek(v), which) {
        (Some(Value::Ok(x)), 0) | (Some(Value::Err(x)), 1) => x,
        _ => return 0,
    };
    unsafe { *out = enc((**inner).clone()) };
    1
}

fn put_parts(values: &[Value], out: *mut Olv) {
    for (i, x) in values.iter().enumerate() {
        unsafe { *out.add(i) = enc(x.clone()) };
    }
}

/// A tuple pattern (kind 0: a tuple, or a list of its length) or a list
/// pattern with no rest (kind 1) of `n` parts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_pat_seq(v: Olv, kind: i32, n: usize, out: *mut Olv) -> i32 {
    let values = match (peek(v), kind) {
        (Some(Value::Tuple(xs)), 0) | (Some(Value::List(xs)), _) => xs,
        _ => return 0,
    };
    if values.len() != n {
        return 0;
    }
    put_parts(values, out);
    1
}

/// `Name(p, ..)` with `n` parts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_pat_variant(
    v: Olv,
    name: *const c_char,
    n: usize,
    out: *mut Olv,
) -> i32 {
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    match peek(v) {
        Some(Value::Enum(e)) => {
            if e.variant_name.as_bytes() != name {
                return 0;
            }
            match &e.variant_data {
                olang::ast::EnumVariantData::Unit => (n == 0) as i32,
                olang::ast::EnumVariantData::Tuple(values) => {
                    if values.len() != n {
                        return 0;
                    }
                    put_parts(values, out);
                    1
                }
                olang::ast::EnumVariantData::Struct(fields) => {
                    if fields.len() != n {
                        return 0;
                    }
                    let mut named: Vec<(&String, &Value)> = fields.iter().collect();
                    named.sort_by_key(|(k, _)| k.as_str());
                    for (i, (_, x)) in named.iter().enumerate() {
                        unsafe { *out.add(i) = enc((*x).clone()) };
                    }
                    1
                }
            }
        }
        // the interpreter's older tuple-shaped variants: any name
        Some(Value::Tuple(values)) => {
            if values.len() != n {
                return 0;
            }
            put_parts(values, out);
            1
        }
        _ => 0,
    }
}

/// `xs = col.set(xs, i, v)` (mode 0), `col.swap(xs, i, j)` (1) or
/// `xs[i] = v` (2) done in place when the slot's list is held by nothing
/// else; a shared list is copied with the item in it, and the slot holds
/// the copy. 0 when not done (the index is no Int in range, a shared
/// `col.swap`), and the caller asks the builtin, which says any error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_list_update(slot: *mut Olv, a: Olv, b: Olv, mode: i32) -> i32 {
    let w = unsafe { *slot };
    if !is_heap(w) || a & 1 != 1 {
        return 0;
    }
    let outer = w as *const Value;
    // the word's Arc must be this slot's alone
    let held = unsafe { Arc::from_raw(outer) };
    let sole = Arc::strong_count(&held) == 1 && Arc::weak_count(&held) == 0;
    std::mem::forget(held);
    let own_copy = |items: &[Value]| -> i32 {
        let at = (a as i64) >> 1;
        if mode == 1 || !(0..items.len() as i64).contains(&at) {
            return 0;
        }
        let mut copy = items.to_vec();
        copy[at as usize] = dec(b);
        unsafe { *slot = enc(Value::List(Arc::new(copy))) };
        olr_drop_heap(w);
        1
    };
    if !sole {
        return match peek(w) {
            Some(Value::List(items)) => own_copy(items),
            _ => 0,
        };
    }
    let value = unsafe { &mut *(outer as *mut Value) };
    let Value::List(list) = value else {
        return 0;
    };
    let Some(items) = Arc::get_mut(list) else {
        return own_copy(list);
    };
    let len = items.len() as i64;
    let at = |i: i64| -> Option<usize> { (0..len).contains(&i).then_some(i as usize) };
    let i = (a as i64) >> 1;
    match mode {
        0 | 2 => {
            let Some(i) = at(i) else { return 0 };
            items[i] = dec(b);
            1
        }
        1 => {
            if b & 1 != 1 {
                return 0;
            }
            let (Some(i), Some(j)) = (at(i), at((b as i64) >> 1)) else {
                return 0;
            };
            items.swap(i, j);
            1
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_list_get(list: Olv, i: usize) -> Olv {
    match peek(list) {
        Some(Value::List(items)) => enc(items.get(i).cloned().unwrap_or(Value::Unit)),
        _ => UNIT,
    }
}

/// A poll at a loop's back edge or a call, as the interpreter's: 0 with
/// the stop raised when this thread was asked to stop (`task.interrupt`,
/// a set cancel token, a budget run out), else 1. Counts a step under a
/// step budget.
#[unsafe(no_mangle)]
pub extern "C" fn olr_poll() -> i32 {
    if olang::interrupt::pending_step() {
        fail_msg(olang::interrupt::stop_message());
        return 0;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_raise_nomatch() -> Olv {
    fail(InterpreterError::PatternMatchFailed)
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_raise_arity(expected: usize, got: usize) -> Olv {
    fail(InterpreterError::ArityMismatch { expected, got })
}

#[unsafe(no_mangle)]
pub extern "C" fn olr_raise_depth() -> Olv {
    fail_msg(
        "Maximum call depth (100000) exceeded - possible infinite recursion or very deep call stack",
    )
}

/// A literal pattern's test, for heap values.
#[unsafe(no_mangle)]
pub extern "C" fn olr_same(a: Olv, b: Olv) -> i32 {
    (dec(a) == dec(b)) as i32
}

/// End the program: output flushed, the terminal put back.
#[unsafe(no_mangle)]
pub extern "C" fn olr_exit(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    print_call_counts();
    olang::stdlib::tty::restore_terminal();
    std::process::exit(code)
}

/// Runs the program the way `olang run` does: on a thread named "main"
/// with the interpreter's 256 MB stack, while the process's first thread
/// is kept for the platform's event loop (macOS opens windows only there).
/// The lean runtime has no windows, and waits for the thread as an olang
/// built without `gui` does.
#[unsafe(no_mangle)]
pub extern "C" fn olr_host(program: extern "C" fn() -> i32) -> i32 {
    let spawn = move || {
        std::thread::Builder::new()
            .name("main".to_string())
            .stack_size(256 * 1024 * 1024)
            .spawn(move || program())
            .expect("starting the program's thread")
    };
    #[cfg(feature = "whole-engine")]
    return olang::stdlib::gui::platform::host(spawn);
    #[cfg(not(feature = "whole-engine"))]
    return spawn().join().unwrap_or(1);
}

// ------------------------------------------------------------- islands
// Typed code inside a boxed program (olang-aot's island.rs): its lists are
// the typed runtime's `ol_list`, made here from boxed lists and back. A
// thread keeps the last lists it converted, by the boxed list they came
// from, so a list passed to several typed functions (or handed back from
// one) is converted once. A cached list always holds a count, so typed
// code never writes one in place.

#[repr(C)]
struct OlList {
    rc: i64,
    tag: i64,
    len: i64,
    cap: i64,
    heap: i64,
    data: *mut u64,
}

const OL_TAG_LIST: i64 = 2;
const TYPED_CACHE: usize = 48;

unsafe extern "C" {
    fn malloc(n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

struct TypedEntry {
    boxed: Arc<Vec<Value>>,
    typed: *mut OlList,
    kind: i32,
}

struct TypedCache(Vec<TypedEntry>);

impl Drop for TypedCache {
    fn drop(&mut self) {
        for e in self.0.drain(..) {
            release_typed(e.typed);
        }
    }
}

thread_local! {
    static TYPED: RefCell<TypedCache> = const { RefCell::new(TypedCache(Vec::new())) };
}

fn release_typed(p: *mut OlList) {
    unsafe {
        if (*p).rc > 0 {
            (*p).rc -= 1;
            if (*p).rc == 0 {
                free((*p).data as *mut c_void);
                free(p as *mut c_void);
            }
        }
    }
}

fn remember_typed(entry: TypedEntry) {
    TYPED.with(|c| {
        let mut c = c.borrow_mut();
        if c.0.len() >= TYPED_CACHE {
            let old = c.0.remove(0);
            release_typed(old.typed);
        }
        c.0.push(entry);
    });
}

/// A boxed list as a typed one of Ints (`kind` 0) or Floats (1), counted
/// for the caller; NULL when it is not a list of only those.
#[unsafe(no_mangle)]
pub extern "C" fn olr_typed_list(w: Olv, kind: i32) -> *mut c_void {
    let Some(Value::List(items)) = peek(w) else {
        return std::ptr::null_mut();
    };
    let hit = TYPED.with(|c| {
        c.borrow()
            .0
            .iter()
            .find(|e| e.kind == kind && Arc::ptr_eq(&e.boxed, items))
            .map(|e| e.typed)
    });
    if let Some(p) = hit {
        unsafe { (*p).rc += 1 };
        return p as *mut c_void;
    }
    let n = items.len();
    let data = unsafe { malloc(8 * n.max(1)) } as *mut u64;
    for (i, v) in items.iter().enumerate() {
        let bits = match (kind, v) {
            (0, Value::Integer(x)) => *x as u64,
            (1, Value::Float(x)) => x.to_bits(),
            _ => {
                unsafe { free(data as *mut c_void) };
                return std::ptr::null_mut();
            }
        };
        unsafe { *data.add(i) = bits };
    }
    let p = unsafe { malloc(std::mem::size_of::<OlList>()) } as *mut OlList;
    unsafe {
        p.write(OlList {
            rc: 2,
            tag: OL_TAG_LIST,
            len: n as i64,
            cap: n as i64,
            heap: 0,
            data,
        })
    };
    remember_typed(TypedEntry {
        boxed: items.clone(),
        typed: p,
        kind,
    });
    p as *mut c_void
}

/// A typed list a typed function answered (its count is handed over) as
/// a boxed list: the boxed list it came from when it is one this thread
/// converted, else a new one, remembered.
#[unsafe(no_mangle)]
pub extern "C" fn olr_from_typed_list(p: *mut c_void, kind: i32) -> Olv {
    let p = p as *mut OlList;
    let hit = TYPED.with(|c| {
        c.borrow()
            .0
            .iter()
            .find(|e| e.kind == kind && e.typed == p)
            .map(|e| e.boxed.clone())
    });
    if let Some(boxed) = hit {
        release_typed(p);
        return enc(Value::List(boxed));
    }
    let n = unsafe { (*p).len } as usize;
    let data = unsafe { (*p).data };
    let items: Vec<Value> = (0..n)
        .map(|i| {
            let bits = unsafe { *data.add(i) };
            if kind == 0 {
                Value::Integer(bits as i64)
            } else {
                Value::Float(f64::from_bits(bits))
            }
        })
        .collect();
    let boxed = Arc::new(items);
    remember_typed(TypedEntry {
        boxed: boxed.clone(),
        typed: p,
        kind,
    });
    enc(Value::List(boxed))
}

/// A Float argument's value (1), or 0 when it is not a Float.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_float_of(w: Olv, out: *mut f64) -> i32 {
    match peek(w) {
        Some(Value::Float(f)) => {
            unsafe { *out = *f };
            1
        }
        _ => 0,
    }
}

/// An island's error, raised as the interpreter raises its kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn olr_island_fail(kind: *const c_char, msg: *const c_char) {
    let kind = unsafe { CStr::from_ptr(kind) }.to_string_lossy();
    let msg = unsafe { CStr::from_ptr(msg) }
        .to_string_lossy()
        .into_owned();
    if kind == "Type error" {
        fail_type(msg);
    } else {
        fail_msg(msg);
    }
}
