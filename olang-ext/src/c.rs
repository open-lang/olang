//! The C ABI: modules written in Zig, C or any language that can make a
//! C function, turned into a [`Module`] like any Rust one.
//!
//! The other side sees two things. It exports one function,
//!
//! ```c
//! const OlModule *olang_ext_module_NAME(const OlApi *api);
//! ```
//!
//! which keeps `api` and returns a description of the module: its name,
//! its functions (name, parameters, capabilities, doc, a C function) and
//! its types. And it calls back through `api`, a table of functions that
//! read the arguments, make values, allocate for the call and raise.
//! Nothing is linked by name in the other direction, so a module needs
//! no symbol from olang, and a later olang can grow the table without
//! breaking a module built against an older one: `api->size` says how
//! much of it there is.
//!
//! A value is an `OlValue *`, a handle to an [`ExtValue`]. A handle the
//! call is given (an argument) or makes (`api->int_`, `api->list`, ...)
//! lives until the call returns; values a call makes and memory it gets
//! from `api->alloc` are freed then. A value of the module's own type is
//! a pointer the module made, wrapped in an [`ExtObject`] whose drop
//! calls the type's `drop`: olang owns it from the moment it is returned.
//!
//! The header is `include/olang_ext.h` in this crate ([`HEADER`]), and
//! the Zig package built on it is `zig/olang_ext.zig` ([`ZIG_PACKAGE`]).

use crate::ctx::Ctx;
use crate::module::{Args, Cap, Func, Module, Raise};
use crate::object::{ExtObject, Obj};
use crate::value::ExtValue;
use std::alloc::Layout;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Arc, Mutex, OnceLock};

/// `olang_ext.h`, the C header for this ABI.
pub const HEADER: &str = include_str!("../include/olang_ext.h");

/// `olang_ext.zig`, the Zig package on top of the header: what
/// `olang ext build` gives a Zig extension as its `olang_ext` module.
pub const ZIG_PACKAGE: &str = include_str!("../zig/olang_ext.zig");

/// The Zig version `olang_ext.zig` is written for (major.minor).
pub const ZIG_VERSION: &str = "0.17";

/// What a value is, as `api->kind` says.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlKind {
    Unit = 0,
    Bool = 1,
    Int = 2,
    Float = 3,
    Str = 4,
    Bytes = 5,
    List = 6,
    Tuple = 7,
    Map = 8,
    Ok = 9,
    Err = 10,
    Object = 11,
}

/// A handle to a value: `OlValue *` in C, an [`ExtValue`] here.
pub type OlValue = ExtValue;

/// One function's body.
pub type OlFn = unsafe extern "C" fn(call: *mut OlCall) -> *const OlValue;

/// One function of a module, as the other side describes it.
#[repr(C)]
pub struct OlFunc {
    pub name: *const c_char,
    /// Parameter names; one ending in `?` may be left out of a call.
    pub params: *const *const c_char,
    pub nparams: usize,
    /// Capability names beside the module's (`"fs.read"`, `"net"`, ...).
    pub caps: *const *const c_char,
    pub ncaps: usize,
    /// One line for `:help`, or null.
    pub doc: *const c_char,
    pub call: Option<OlFn>,
}

/// A type the module's values have.
#[repr(C)]
pub struct OlType {
    /// `typeof`'s answer.
    pub name: *const c_char,
    /// The fields `value.name` reads, for the checker and `:help`.
    pub fields: *const *const c_char,
    pub nfields: usize,
    /// Frees a value; null when there is nothing to free.
    pub drop: Option<unsafe extern "C" fn(data: *mut c_void)>,
    /// Writes what `println` shows through `api->text_write`; null shows
    /// the type's name.
    pub display: Option<unsafe extern "C" fn(data: *const c_void, out: *mut OlText)>,
    /// `==` between two values of this type; null compares identity.
    pub equals: Option<unsafe extern "C" fn(a: *const c_void, b: *const c_void) -> bool>,
    /// Writes a hash to `*out` and returns true, or returns false for a
    /// type that cannot be hashed; null cannot be hashed.
    pub hash: Option<unsafe extern "C" fn(data: *const c_void, out: *mut u64) -> bool>,
    /// `value.name`: the field's value made through `call`, or null for
    /// a field the type does not have.
    pub field: Option<
        unsafe extern "C" fn(
            data: *const c_void,
            name: *const u8,
            len: usize,
            call: *mut OlCall,
        ) -> *const OlValue,
    >,
    /// Whether a value must stay on the thread that made it.
    pub confined: bool,
}

/// A whole module, as `olang_ext_module_NAME` returns it.
#[repr(C)]
pub struct OlModule {
    /// The `OL_API_MAJOR` and `OL_API_MINOR` it was built against.
    pub api_major: u32,
    pub api_minor: u32,
    pub name: *const c_char,
    pub doc: *const c_char,
    /// Capabilities every function uses.
    pub caps: *const *const c_char,
    pub ncaps: usize,
    pub funcs: *const OlFunc,
    pub nfuncs: usize,
    pub types: *const *const OlType,
    pub ntypes: usize,
}

/// Text a type's `display` writes into.
pub struct OlText(String);

/// One call, or one field read: its arguments, the values and memory it
/// made, and whether it raised.
pub struct OlCall {
    function: &'static str,
    params: &'static [&'static str],
    args: *const ExtValue,
    nargs: usize,
    stop: Option<crate::ctx::StopFn>,
    // boxed: a handle is the value's address, which must not move as
    // the call makes more
    #[allow(clippy::vec_box)]
    values: RefCell<Vec<Box<ExtValue>>>,
    memory: RefCell<Vec<(*mut u8, Layout)>>,
    raised: RefCell<Option<Raise>>,
}

impl OlCall {
    fn new(function: &'static str, params: &'static [&'static str], args: &[ExtValue]) -> OlCall {
        OlCall {
            function,
            params,
            args: args.as_ptr(),
            nargs: args.len(),
            stop: None,
            values: RefCell::new(Vec::new()),
            memory: RefCell::new(Vec::new()),
            raised: RefCell::new(None),
        }
    }

    fn keep(&self, v: ExtValue) -> *const OlValue {
        let b = Box::new(v);
        let p: *const ExtValue = &*b;
        self.values.borrow_mut().push(b);
        p
    }

    fn args(&self) -> &[ExtValue] {
        if self.nargs == 0 {
            return &[];
        }
        // SAFETY: args outlives the call it was made for.
        unsafe { std::slice::from_raw_parts(self.args, self.nargs) }
    }

    fn raise(&self, r: Raise) -> *const OlValue {
        *self.raised.borrow_mut() = Some(r);
        std::ptr::null()
    }
}

impl Drop for OlCall {
    fn drop(&mut self) {
        for (p, layout) in self.memory.get_mut().drain(..) {
            // SAFETY: allocated by `alloc` with this layout.
            unsafe { std::alloc::dealloc(p, layout) };
        }
    }
}

/// The table of functions the other side calls. Its layout only grows:
/// a field is never removed or moved, and `size` tells a module built
/// against a newer header how much of it this olang has.
#[repr(C)]
pub struct OlApi {
    pub size: usize,
    pub api_major: u32,
    pub api_minor: u32,

    // the call
    pub argc: unsafe extern "C" fn(call: *mut OlCall) -> usize,
    pub arg: unsafe extern "C" fn(call: *mut OlCall, i: usize) -> *const OlValue,
    pub raise:
        unsafe extern "C" fn(call: *mut OlCall, msg: *const u8, len: usize) -> *const OlValue,
    pub raise_stopped: unsafe extern "C" fn(call: *mut OlCall) -> *const OlValue,
    pub arg_error: unsafe extern "C" fn(
        call: *mut OlCall,
        i: usize,
        expected: *const u8,
        len: usize,
    ) -> *const OlValue,
    pub should_stop: unsafe extern "C" fn(call: *mut OlCall) -> bool,
    pub alloc: unsafe extern "C" fn(call: *mut OlCall, size: usize, align: usize) -> *mut u8,

    // reading a value
    pub kind: unsafe extern "C" fn(v: *const OlValue) -> u32,
    pub type_name: unsafe extern "C" fn(v: *const OlValue, len: *mut usize) -> *const u8,
    pub get_bool: unsafe extern "C" fn(v: *const OlValue) -> bool,
    pub get_int: unsafe extern "C" fn(v: *const OlValue) -> i64,
    pub get_float: unsafe extern "C" fn(v: *const OlValue) -> f64,
    pub get_str: unsafe extern "C" fn(v: *const OlValue, len: *mut usize) -> *const u8,
    pub len: unsafe extern "C" fn(v: *const OlValue) -> usize,
    pub at: unsafe extern "C" fn(v: *const OlValue, i: usize) -> *const OlValue,
    pub map_key: unsafe extern "C" fn(v: *const OlValue, i: usize, len: *mut usize) -> *const u8,
    pub map_get:
        unsafe extern "C" fn(v: *const OlValue, key: *const u8, len: usize) -> *const OlValue,
    pub inner: unsafe extern "C" fn(v: *const OlValue) -> *const OlValue,
    pub object_data: unsafe extern "C" fn(v: *const OlValue, ty: *const OlType) -> *mut c_void,

    // making a value
    pub unit: unsafe extern "C" fn(call: *mut OlCall) -> *const OlValue,
    pub boolean: unsafe extern "C" fn(call: *mut OlCall, b: bool) -> *const OlValue,
    pub int_: unsafe extern "C" fn(call: *mut OlCall, i: i64) -> *const OlValue,
    pub float_: unsafe extern "C" fn(call: *mut OlCall, x: f64) -> *const OlValue,
    pub str_: unsafe extern "C" fn(call: *mut OlCall, s: *const u8, len: usize) -> *const OlValue,
    pub bytes: unsafe extern "C" fn(call: *mut OlCall, s: *const u8, len: usize) -> *const OlValue,
    pub list: unsafe extern "C" fn(call: *mut OlCall) -> *const OlValue,
    pub tuple: unsafe extern "C" fn(call: *mut OlCall) -> *const OlValue,
    pub map: unsafe extern "C" fn(call: *mut OlCall) -> *const OlValue,
    pub push: unsafe extern "C" fn(seq: *const OlValue, item: *const OlValue) -> bool,
    pub put: unsafe extern "C" fn(
        map: *const OlValue,
        key: *const u8,
        len: usize,
        value: *const OlValue,
    ) -> bool,
    pub ok: unsafe extern "C" fn(call: *mut OlCall, v: *const OlValue) -> *const OlValue,
    pub err: unsafe extern "C" fn(call: *mut OlCall, v: *const OlValue) -> *const OlValue,
    pub object: unsafe extern "C" fn(
        call: *mut OlCall,
        ty: *const OlType,
        data: *mut c_void,
    ) -> *const OlValue,

    // a type's display
    pub text_write: unsafe extern "C" fn(out: *mut OlText, s: *const u8, len: usize),
}

/// The table olang hands every module.
pub static API: OlApi = OlApi {
    size: std::mem::size_of::<OlApi>(),
    api_major: crate::API_VERSION.0,
    api_minor: crate::API_VERSION.1,
    argc: api_argc,
    arg: api_arg,
    raise: api_raise,
    raise_stopped: api_raise_stopped,
    arg_error: api_arg_error,
    should_stop: api_should_stop,
    alloc: api_alloc,
    kind: api_kind,
    type_name: api_type_name,
    get_bool: api_get_bool,
    get_int: api_get_int,
    get_float: api_get_float,
    get_str: api_get_str,
    len: api_len,
    at: api_at,
    map_key: api_map_key,
    map_get: api_map_get,
    inner: api_inner,
    object_data: api_object_data,
    unit: api_unit,
    boolean: api_bool,
    int_: api_int,
    float_: api_float,
    str_: api_str,
    bytes: api_bytes,
    list: api_list,
    tuple: api_tuple,
    map: api_map,
    push: api_push,
    put: api_put,
    ok: api_ok,
    err: api_err,
    object: api_object,
    text_write: api_text_write,
};

static UNIT: ExtValue = ExtValue::Unit;

unsafe fn call_ref<'a>(call: *mut OlCall) -> &'a OlCall {
    // SAFETY: olang made `call` for this call and it lives until it returns.
    unsafe { &*call }
}

unsafe fn val<'a>(v: *const OlValue) -> &'a ExtValue {
    if v.is_null() { &UNIT } else { unsafe { &*v } }
}

unsafe fn bytes_of<'a>(s: *const u8, len: usize) -> &'a [u8] {
    if s.is_null() || len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(s, len) }
    }
}

unsafe fn text_of(s: *const u8, len: usize) -> String {
    String::from_utf8_lossy(unsafe { bytes_of(s, len) }).into_owned()
}

unsafe extern "C" fn api_argc(call: *mut OlCall) -> usize {
    unsafe { call_ref(call) }.nargs
}

unsafe extern "C" fn api_arg(call: *mut OlCall, i: usize) -> *const OlValue {
    let c = unsafe { call_ref(call) };
    c.args().get(i).map_or(&UNIT as *const _, |v| v as *const _)
}

unsafe extern "C" fn api_raise(call: *mut OlCall, msg: *const u8, len: usize) -> *const OlValue {
    let c = unsafe { call_ref(call) };
    c.raise(Raise::new(unsafe { text_of(msg, len) }))
}

unsafe extern "C" fn api_raise_stopped(call: *mut OlCall) -> *const OlValue {
    unsafe { call_ref(call) }.raise(Raise::stopped())
}

unsafe extern "C" fn api_arg_error(
    call: *mut OlCall,
    i: usize,
    expected: *const u8,
    len: usize,
) -> *const OlValue {
    let c = unsafe { call_ref(call) };
    let expected = unsafe { text_of(expected, len) };
    let args = Args::new(c.function, c.params, c.args());
    c.raise(args.wrong(i, &expected))
}

unsafe extern "C" fn api_should_stop(call: *mut OlCall) -> bool {
    unsafe { call_ref(call) }.stop.is_some_and(|f| f())
}

unsafe extern "C" fn api_alloc(call: *mut OlCall, size: usize, align: usize) -> *mut u8 {
    let c = unsafe { call_ref(call) };
    let Ok(layout) = Layout::from_size_align(size.max(1), align.max(1)) else {
        return std::ptr::null_mut();
    };
    // SAFETY: the layout is not zero-sized.
    let p = unsafe { std::alloc::alloc(layout) };
    if !p.is_null() {
        c.memory.borrow_mut().push((p, layout));
    }
    p
}

unsafe extern "C" fn api_kind(v: *const OlValue) -> u32 {
    (match unsafe { val(v) } {
        ExtValue::Unit => OlKind::Unit,
        ExtValue::Bool(_) => OlKind::Bool,
        ExtValue::Int(_) => OlKind::Int,
        ExtValue::Float(_) => OlKind::Float,
        ExtValue::Str(_) => OlKind::Str,
        ExtValue::Bytes(_) => OlKind::Bytes,
        ExtValue::List(_) => OlKind::List,
        ExtValue::Tuple(_) => OlKind::Tuple,
        ExtValue::Map(_) => OlKind::Map,
        ExtValue::Ok(_) => OlKind::Ok,
        ExtValue::Err(_) => OlKind::Err,
        ExtValue::Object(_) => OlKind::Object,
    }) as u32
}

unsafe extern "C" fn api_type_name(v: *const OlValue, len: *mut usize) -> *const u8 {
    let name = unsafe { val(v) }.type_name();
    if !len.is_null() {
        unsafe { *len = name.len() };
    }
    name.as_ptr()
}

unsafe extern "C" fn api_get_bool(v: *const OlValue) -> bool {
    matches!(unsafe { val(v) }, ExtValue::Bool(true))
}

unsafe extern "C" fn api_get_int(v: *const OlValue) -> i64 {
    match unsafe { val(v) } {
        ExtValue::Int(i) => *i,
        _ => 0,
    }
}

unsafe extern "C" fn api_get_float(v: *const OlValue) -> f64 {
    match unsafe { val(v) } {
        ExtValue::Float(x) => *x,
        ExtValue::Int(i) => *i as f64,
        _ => 0.0,
    }
}

unsafe extern "C" fn api_get_str(v: *const OlValue, len: *mut usize) -> *const u8 {
    let s: &[u8] = match unsafe { val(v) } {
        ExtValue::Str(s) => s.as_bytes(),
        ExtValue::Bytes(b) => b,
        _ => &[],
    };
    if !len.is_null() {
        unsafe { *len = s.len() };
    }
    s.as_ptr()
}

unsafe extern "C" fn api_len(v: *const OlValue) -> usize {
    match unsafe { val(v) } {
        ExtValue::List(xs) | ExtValue::Tuple(xs) => xs.len(),
        ExtValue::Map(m) => m.len(),
        ExtValue::Str(s) => s.len(),
        ExtValue::Bytes(b) => b.len(),
        _ => 0,
    }
}

unsafe extern "C" fn api_at(v: *const OlValue, i: usize) -> *const OlValue {
    let item = match unsafe { val(v) } {
        ExtValue::List(xs) | ExtValue::Tuple(xs) => xs.get(i),
        ExtValue::Map(m) => m.get(i).map(|(_, v)| v),
        _ => None,
    };
    item.map_or(&UNIT as *const _, |x| x as *const _)
}

unsafe extern "C" fn api_map_key(v: *const OlValue, i: usize, len: *mut usize) -> *const u8 {
    let key = match unsafe { val(v) } {
        ExtValue::Map(m) => m.get(i).map(|(k, _)| k.as_str()).unwrap_or(""),
        _ => "",
    };
    if !len.is_null() {
        unsafe { *len = key.len() };
    }
    key.as_ptr()
}

unsafe extern "C" fn api_map_get(v: *const OlValue, key: *const u8, len: usize) -> *const OlValue {
    let key = unsafe { bytes_of(key, len) };
    match unsafe { val(v) } {
        ExtValue::Map(m) => m
            .iter()
            .find(|(k, _)| k.as_bytes() == key)
            .map_or(std::ptr::null(), |(_, v)| v as *const _),
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn api_inner(v: *const OlValue) -> *const OlValue {
    match unsafe { val(v) } {
        ExtValue::Ok(x) | ExtValue::Err(x) => &**x as *const _,
        _ => &UNIT as *const _,
    }
}

unsafe extern "C" fn api_object_data(v: *const OlValue, ty: *const OlType) -> *mut c_void {
    match unsafe { val(v) } {
        ExtValue::Object(o) => match o.downcast_ref::<CObject>() {
            Some(c) if std::ptr::eq(c.ty.raw, ty) => c.data,
            _ => std::ptr::null_mut(),
        },
        _ => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn api_unit(call: *mut OlCall) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Unit)
}

unsafe extern "C" fn api_bool(call: *mut OlCall, b: bool) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Bool(b))
}

unsafe extern "C" fn api_int(call: *mut OlCall, i: i64) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Int(i))
}

unsafe extern "C" fn api_float(call: *mut OlCall, x: f64) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Float(x))
}

unsafe extern "C" fn api_str(call: *mut OlCall, s: *const u8, len: usize) -> *const OlValue {
    let c = unsafe { call_ref(call) };
    match std::str::from_utf8(unsafe { bytes_of(s, len) }) {
        Ok(s) => c.keep(ExtValue::Str(s.to_string())),
        Err(e) => c.raise(Raise::new(format!(
            "returned a string that is not UTF-8 ({e})"
        ))),
    }
}

unsafe extern "C" fn api_bytes(call: *mut OlCall, s: *const u8, len: usize) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Bytes(unsafe { bytes_of(s, len) }.to_vec()))
}

unsafe extern "C" fn api_list(call: *mut OlCall) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::List(Vec::new()))
}

unsafe extern "C" fn api_tuple(call: *mut OlCall) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Tuple(Vec::new()))
}

unsafe extern "C" fn api_map(call: *mut OlCall) -> *const OlValue {
    unsafe { call_ref(call) }.keep(ExtValue::Map(Vec::new()))
}

/// The value behind a handle the call made, to change it. Only values
/// a call made are boxes it owns, so only they may be changed: an
/// argument is never.
unsafe fn made_mut<'a>(v: *const OlValue) -> Option<&'a mut ExtValue> {
    if v.is_null() {
        return None;
    }
    // SAFETY: the other side passes a list, tuple or map it made with
    // `list`, `tuple` or `map` (the header says so); those are boxes the
    // call owns and nothing else borrows while the call runs.
    Some(unsafe { &mut *(v as *mut ExtValue) })
}

unsafe extern "C" fn api_push(seq: *const OlValue, item: *const OlValue) -> bool {
    let item = unsafe { val(item) }.clone();
    match unsafe { made_mut(seq) } {
        Some(ExtValue::List(xs)) | Some(ExtValue::Tuple(xs)) => {
            xs.push(item);
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn api_put(
    map: *const OlValue,
    key: *const u8,
    len: usize,
    value: *const OlValue,
) -> bool {
    let key = unsafe { text_of(key, len) };
    let value = unsafe { val(value) }.clone();
    match unsafe { made_mut(map) } {
        Some(ExtValue::Map(m)) => {
            match m.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => m.push((key, value)),
            }
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn api_ok(call: *mut OlCall, v: *const OlValue) -> *const OlValue {
    let v = unsafe { val(v) }.clone();
    unsafe { call_ref(call) }.keep(ExtValue::Ok(Box::new(v)))
}

unsafe extern "C" fn api_err(call: *mut OlCall, v: *const OlValue) -> *const OlValue {
    let v = unsafe { val(v) }.clone();
    unsafe { call_ref(call) }.keep(ExtValue::Err(Box::new(v)))
}

unsafe extern "C" fn api_object(
    call: *mut OlCall,
    ty: *const OlType,
    data: *mut c_void,
) -> *const OlValue {
    let c = unsafe { call_ref(call) };
    let Some(t) = types().lock().unwrap().get(&(ty as usize)).copied() else {
        // a type the module did not list: free it, and say so
        if !ty.is_null()
            && let Some(drop) = unsafe { (*ty).drop }
        {
            unsafe { drop(data) };
        }
        return c.raise(Raise::new(
            "made a value of a type its module does not list in `types`",
        ));
    };
    c.keep(ExtValue::Object(Obj::from_arc(Arc::new(CObject {
        ty: t,
        data,
    }))))
}

unsafe extern "C" fn api_text_write(out: *mut OlText, s: *const u8, len: usize) {
    if out.is_null() {
        return;
    }
    let text = unsafe { &mut *out };
    text.0
        .push_str(&String::from_utf8_lossy(unsafe { bytes_of(s, len) }));
}

/// A type the other side made, read once at install.
struct CType {
    raw: *const OlType,
    name: &'static str,
    fields: &'static [&'static str],
}

// SAFETY: an OlType is static data of the module, read-only.
unsafe impl Send for CType {}
unsafe impl Sync for CType {}

/// Every type the installed modules listed, by the address of its
/// `OlType`.
fn types() -> &'static Mutex<HashMap<usize, &'static CType>> {
    static TYPES: OnceLock<Mutex<HashMap<usize, &'static CType>>> = OnceLock::new();
    TYPES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A value of a type the other side made: its data and its type.
struct CObject {
    ty: &'static CType,
    data: *mut c_void,
}

// SAFETY: the header requires a type's values to be safe to share
// between threads unless the type says `confined`, and olang keeps a
// confined value on its thread.
unsafe impl Send for CObject {}
unsafe impl Sync for CObject {}

impl CObject {
    fn raw(&self) -> &OlType {
        // SAFETY: the module's static data.
        unsafe { &*self.ty.raw }
    }
}

impl Drop for CObject {
    fn drop(&mut self) {
        if let Some(drop) = self.raw().drop {
            unsafe { drop(self.data) };
        }
    }
}

impl ExtObject for CObject {
    fn type_name(&self) -> &'static str {
        self.ty.name
    }

    fn display(&self) -> String {
        match self.raw().display {
            Some(f) => {
                let mut out = OlText(String::new());
                unsafe { f(self.data, &mut out) };
                out.0
            }
            None => format!("<{}>", self.ty.name),
        }
    }

    fn equals(&self, other: &dyn ExtObject) -> bool {
        let Some(o) = other.downcast_ref::<CObject>() else {
            return false;
        };
        if self.data == o.data {
            return true;
        }
        match (std::ptr::eq(self.ty.raw, o.ty.raw), self.raw().equals) {
            (true, Some(f)) => unsafe { f(self.data, o.data) },
            _ => false,
        }
    }

    fn field(&self, name: &str) -> Option<ExtValue> {
        let f = self.raw().field?;
        let call = OlCall::new(self.ty.name, &[], &[]);
        let p = &call as *const OlCall as *mut OlCall;
        let v = unsafe { f(self.data, name.as_ptr(), name.len(), p) };
        if v.is_null() || call.raised.borrow().is_some() {
            return None;
        }
        Some(unsafe { &*v }.clone())
    }

    fn fields(&self) -> &'static [&'static str] {
        self.ty.fields
    }

    fn hash64(&self) -> Option<u64> {
        let f = self.raw().hash?;
        let mut out = 0u64;
        unsafe { f(self.data, &mut out) }.then_some(out)
    }

    fn confined(&self) -> bool {
        self.raw().confined
    }
}

/// A C string the module keeps for the life of the process, as a
/// `&'static str`; Err names what was not text.
unsafe fn cstr(p: *const c_char, what: &str) -> Result<&'static str, String> {
    if p.is_null() {
        return Err(format!("{what} is null"));
    }
    let s = unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| format!("{what} is not UTF-8"))?;
    Ok(Box::leak(s.to_string().into_boxed_str()))
}

unsafe fn cstr_or_empty(p: *const c_char, what: &str) -> Result<&'static str, String> {
    if p.is_null() {
        Ok("")
    } else {
        unsafe { cstr(p, what) }
    }
}

unsafe fn cstrs(
    p: *const *const c_char,
    n: usize,
    what: &str,
) -> Result<&'static [&'static str], String> {
    if n == 0 {
        return Ok(&[]);
    }
    if p.is_null() {
        return Err(format!("{what} is null"));
    }
    let items = unsafe { std::slice::from_raw_parts(p, n) };
    let mut out = Vec::with_capacity(n);
    for (i, s) in items.iter().enumerate() {
        out.push(unsafe { cstr(*s, &format!("{what}[{i}]")) }?);
    }
    Ok(Box::leak(out.into_boxed_slice()))
}

unsafe fn caps(p: *const *const c_char, n: usize, what: &str) -> Result<Vec<Cap>, String> {
    let names = unsafe { cstrs(p, n, what) }?;
    names
        .iter()
        .map(|name| {
            Cap::parse(name).ok_or_else(|| {
                format!("{what}: `{name}` is not a capability (fs.read, fs, net, db, proc or env)")
            })
        })
        .collect()
}

/// The module a C ABI entry point returns, as a [`Module`]: what a Zig
/// extension's wrapper crate gives `install`.
///
/// ```ignore
/// unsafe extern "C" {
///     fn olang_ext_module_fastzig(api: *const OlApi) -> *const OlModule;
/// }
/// pub fn module() -> Module {
///     olang_ext::c::module("fastzig", olang_ext_module_fastzig)
/// }
/// ```
///
/// A descriptor that cannot be read (a null name, a capability olang
/// does not know, a function with no body) is a bug in the extension:
/// the module that comes back is named after the entry point and fails
/// [`Module::validate`] with what was wrong, so `install` refuses it by
/// name before any program runs.
pub fn module(
    entry: &'static str,
    f: unsafe extern "C" fn(api: *const OlApi) -> *const OlModule,
) -> Module {
    // SAFETY: the entry point is the extension's, built against this
    // header; it returns static data or null.
    let desc = unsafe { f(&API) };
    match unsafe { from_desc(desc) } {
        Ok(m) => m,
        Err(e) => broken(entry, e),
    }
}

/// A module `validate` refuses with `why`.
fn broken(entry: &'static str, why: String) -> Module {
    let mut m = Module::new(entry);
    m.invalid = Some(format!("extension `{entry}`: {why}"));
    m
}

unsafe fn from_desc(desc: *const OlModule) -> Result<Module, String> {
    if desc.is_null() {
        return Err("its entry point returned no module".into());
    }
    let d = unsafe { &*desc };
    let name = unsafe { cstr(d.name, "the module's name") }?;
    let mut m = Module::new(name);
    m.api = (d.api_major, d.api_minor);
    m.doc = unsafe { cstr_or_empty(d.doc, "the module's doc") }?;
    m.caps = unsafe { caps(d.caps, d.ncaps, "the module's caps") }?;
    if d.ntypes > 0 && d.types.is_null() {
        return Err("its types are null".into());
    }
    let tys = if d.ntypes == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(d.types, d.ntypes) }
    };
    for (i, t) in tys.iter().enumerate() {
        if t.is_null() {
            return Err(format!("type {i} is null"));
        }
        let raw = unsafe { &**t };
        let ty_name = unsafe { cstr(raw.name, &format!("type {i}'s name")) }?;
        let fields = unsafe { cstrs(raw.fields, raw.nfields, &format!("{ty_name}'s fields")) }?;
        let ct: &'static CType = Box::leak(Box::new(CType {
            raw: *t,
            name: ty_name,
            fields,
        }));
        types().lock().unwrap().insert(*t as usize, ct);
        m.types.push(ty_name);
    }
    if d.nfuncs > 0 && d.funcs.is_null() {
        return Err("its functions are null".into());
    }
    let funcs = if d.nfuncs == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(d.funcs, d.nfuncs) }
    };
    for (i, f) in funcs.iter().enumerate() {
        let fname = unsafe { cstr(f.name, &format!("function {i}'s name")) }?;
        let full: &'static str = Box::leak(format!("{name}.{fname}").into_boxed_str());
        let params = unsafe { cstrs(f.params, f.nparams, &format!("{full}'s params")) }?;
        let fcaps = unsafe { caps(f.caps, f.ncaps, &format!("{full}'s caps")) }?;
        let doc = unsafe { cstr_or_empty(f.doc, &format!("{full}'s doc")) }?;
        let Some(body) = f.call else {
            return Err(format!("{full} has no function to call"));
        };
        m.funcs.push(Func {
            name: fname,
            params,
            caps: fcaps,
            doc,
            call: Arc::new(move |cx: &Ctx, args: &Args| call(body, full, params, cx, args)),
        });
    }
    Ok(m)
}

/// One call into the other side.
fn call(
    body: OlFn,
    full: &'static str,
    params: &'static [&'static str],
    cx: &Ctx,
    args: &Args,
) -> Result<ExtValue, Raise> {
    let values: Vec<&ExtValue> = (0..args.len()).map(|i| args.raw(i)).collect();
    // the arguments as one slice: Args holds them as one already
    let first = values.first().map(|v| *v as *const ExtValue);
    let mut c = OlCall::new(full, params, &[]);
    if let Some(p) = first {
        c.args = p;
        c.nargs = values.len();
    }
    c.stop = Some(cx.stop_fn());
    let p = &mut c as *mut OlCall;
    // SAFETY: the extension's function, given a call that outlives it.
    let out = unsafe { body(p) };
    if let Some(r) = c.raised.borrow_mut().take() {
        return Err(r);
    }
    if out.is_null() {
        return Err(Raise::new("returned no value and raised nothing"));
    }
    Ok(unsafe { &*out }.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn add(call: *mut OlCall) -> *const OlValue {
        let api = &API;
        unsafe {
            let a = (api.arg)(call, 0);
            let b = (api.arg)(call, 1);
            if (api.kind)(a) != OlKind::Int as u32 {
                let w = b"Int";
                return (api.arg_error)(call, 0, w.as_ptr(), w.len());
            }
            let l = (api.list)(call);
            (api.push)(l, (api.int_)(call, (api.get_int)(a) + (api.get_int)(b)));
            (api.push)(l, b);
            l
        }
    }

    static PARAMS: [&CStr; 2] = [c"a", c"b?"];

    struct Desc(OlModule, [OlFunc; 1], [*const c_char; 2]);
    unsafe impl Sync for Desc {}
    unsafe impl Send for Desc {}

    unsafe extern "C" fn entry(_api: *const OlApi) -> *const OlModule {
        static D: OnceLock<Box<Desc>> = OnceLock::new();
        let d = D.get_or_init(|| {
            let mut d = Box::new(Desc(
                OlModule {
                    api_major: crate::API_VERSION.0,
                    api_minor: crate::API_VERSION.1,
                    name: c"cdemo".as_ptr(),
                    doc: std::ptr::null(),
                    caps: std::ptr::null(),
                    ncaps: 0,
                    funcs: std::ptr::null(),
                    nfuncs: 1,
                    types: std::ptr::null(),
                    ntypes: 0,
                },
                [OlFunc {
                    name: c"add".as_ptr(),
                    params: std::ptr::null(),
                    nparams: 2,
                    caps: std::ptr::null(),
                    ncaps: 0,
                    doc: c"a plus b".as_ptr(),
                    call: Some(add),
                }],
                [PARAMS[0].as_ptr(), PARAMS[1].as_ptr()],
            ));
            d.1[0].params = d.2.as_ptr();
            d.0.funcs = d.1.as_ptr();
            d
        });
        &d.0
    }

    #[test]
    fn a_c_module_reads_args_makes_values_and_raises_like_a_rust_one() {
        let m = module("cdemo", entry);
        m.validate().unwrap();
        assert_eq!(m.name, "cdemo");
        let f = m.find("add").unwrap();
        assert_eq!(f.params, ["a", "b?"]);
        assert_eq!(f.doc, "a plus b");
        let cx = Ctx::for_test("cdemo.add");
        let vals = [ExtValue::Int(2), ExtValue::Int(3)];
        let out = (f.call)(&cx, &Args::new("cdemo.add", f.params, &vals)).unwrap();
        assert_eq!(format!("{out:?}"), "[5, 3]");
        let vals = [ExtValue::Str("x".into()), ExtValue::Unit];
        let e = (f.call)(&cx, &Args::new("cdemo.add", f.params, &vals)).unwrap_err();
        assert_eq!(e.message(), "cdemo.add: a must be an Int, got String");
    }

    unsafe extern "C" fn nothing(_: *const OlApi) -> *const OlModule {
        std::ptr::null()
    }

    #[test]
    fn a_module_that_cannot_be_read_is_refused_by_name() {
        let m = module("gone", nothing);
        let e = m.validate().unwrap_err();
        assert_eq!(e, "extension `gone`: its entry point returned no module");
    }
}

#[cfg(test)]
mod header_tests {
    /// The header, the Zig package and the Rust side name one version.
    #[test]
    fn the_header_and_the_zig_package_name_this_api_version() {
        let (major, minor) = crate::API_VERSION;
        assert!(super::HEADER.contains(&format!("#define OL_API_MAJOR {major}\n")));
        assert!(super::HEADER.contains(&format!("#define OL_API_MINOR {minor}\n")));
        assert!(
            super::ZIG_PACKAGE
                .contains(&format!("pub const api_version = .{{ {major}, {minor} }};")),
            "olang_ext.zig's api_version is not {major}.{minor}"
        );
    }

    /// Every field of OlApi is in the header and the Zig package, in order.
    #[test]
    fn the_api_table_has_the_same_fields_in_the_same_order_everywhere() {
        let rust = include_str!("c.rs");
        let start = rust.find("pub struct OlApi {").unwrap();
        let end = start + rust[start..].find("\n}\n").unwrap();
        let fields: Vec<&str> = rust[start..end]
            .lines()
            .filter_map(|l| l.trim().strip_prefix("pub "))
            .filter_map(|l| l.split(':').next())
            .filter(|n| !n.contains(' '))
            .collect();
        assert!(fields.len() > 30, "{fields:?}");
        let order = |text: &str, pat: &dyn Fn(&str) -> String| -> Vec<usize> {
            fields
                .iter()
                .map(|f| {
                    text.find(&pat(f))
                        .unwrap_or_else(|| panic!("{f} is missing: {}", pat(f)))
                })
                .collect()
        };
        let h = super::HEADER;
        let hstart = h.find("typedef struct OlApi {").unwrap();
        let in_h = order(&h[hstart..], &|f| {
            if matches!(f, "size" | "api_major" | "api_minor") {
                format!(" {f};")
            } else {
                format!("(*{f})(")
            }
        });
        assert!(
            in_h.windows(2).all(|w| w[0] < w[1]),
            "the header's OlApi is out of order"
        );
        let z = super::ZIG_PACKAGE;
        let zstart = z.find("pub const OlApi = extern struct {").unwrap();
        let in_z = order(&z[zstart..], &|f| format!("\n    {f}: "));
        assert!(
            in_z.windows(2).all(|w| w[0] < w[1]),
            "olang_ext.zig's OlApi is out of order"
        );
    }
}
