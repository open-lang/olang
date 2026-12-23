//! olang_ext: olang modules written in Zig.
//!
//! A Zig extension is a namespace of plain typed functions and one line
//! that exports it:
//!
//! ```zig
//! const std = @import("std");
//! const ol = @import("olang_ext");
//!
//! pub const fastzig = struct {
//!     pub fn dot(cx: *ol.Ctx, a: []const f64, b: []const f64) !f64 {
//!         if (a.len != b.len) return cx.raise("lengths differ: {d} and {d}", .{ a.len, b.len });
//!         var sum: f64 = 0;
//!         for (a, b) |x, y| sum += x * y;
//!         return sum;
//!     }
//!
//!     pub fn bump(x: i64, by: ?i64) i64 {
//!         return x + (by orelse 1);
//!     }
//! };
//!
//! comptime {
//!     ol.exportModule(fastzig, .{
//!         .name = "fastzig",
//!         .doc = "Small numeric kernels.",
//!         .funcs = .{
//!             .dot = .{ .params = .{ "a", "b" }, .doc = "The dot product of two lists." },
//!             .bump = .{ .params = .{ "x", "by?" } },
//!         },
//!     });
//! }
//! ```
//!
//! Every `pub fn` of the namespace is a function of the olang module.
//! Zig keeps no parameter names, so `.funcs` names them (a name ending in
//! `?` may be left out of a call), with a line of help and capabilities.
//! Parameters and results convert as `toValue` and `fromValue` say; a
//! `*ol.Ctx` parameter is not an argument but the call itself.
//!
//! This file is olang's: `olang ext build` gives it to every Zig
//! extension as the module `olang_ext`, at the version of the olang that
//! builds it. It is written for Zig 0.17.

const std = @import("std");

/// The API version this file speaks (`OL_API_MAJOR`, `OL_API_MINOR`).
pub const api_version = .{ 1, 2 };

// ---------------------------------------------------------------- the ABI

pub const OlValue = opaque {};
pub const OlCall = opaque {};
pub const OlText = opaque {};

pub const Kind = enum(u32) {
    unit = 0,
    bool = 1,
    int = 2,
    float = 3,
    str = 4,
    bytes = 5,
    list = 6,
    tuple = 7,
    map = 8,
    ok = 9,
    err = 10,
    object = 11,
    _,
};

const V = ?*const OlValue;
pub const OlFn = *const fn (call: *OlCall) callconv(.c) V;

pub const OlFunc = extern struct {
    name: [*:0]const u8,
    params: ?[*]const [*:0]const u8,
    nparams: usize,
    caps: ?[*]const [*:0]const u8,
    ncaps: usize,
    doc: ?[*:0]const u8,
    call: ?OlFn,
};

pub const OlType = extern struct {
    name: [*:0]const u8,
    fields: ?[*]const [*:0]const u8,
    nfields: usize,
    drop: ?*const fn (data: *anyopaque) callconv(.c) void,
    display: ?*const fn (data: *const anyopaque, out: *OlText) callconv(.c) void,
    equals: ?*const fn (a: *const anyopaque, b: *const anyopaque) callconv(.c) bool,
    hash: ?*const fn (data: *const anyopaque, out: *u64) callconv(.c) bool,
    field: ?*const fn (data: *const anyopaque, name: [*]const u8, len: usize, call: *OlCall) callconv(.c) V,
    confined: bool,
};

pub const OlModule = extern struct {
    api_major: u32,
    api_minor: u32,
    name: [*:0]const u8,
    doc: ?[*:0]const u8,
    caps: ?[*]const [*:0]const u8,
    ncaps: usize,
    funcs: ?[*]const OlFunc,
    nfuncs: usize,
    types: ?[*]const *const OlType,
    ntypes: usize,
};

pub const OlApi = extern struct {
    size: usize,
    api_major: u32,
    api_minor: u32,

    argc: *const fn (call: *OlCall) callconv(.c) usize,
    arg: *const fn (call: *OlCall, i: usize) callconv(.c) *const OlValue,
    raise: *const fn (call: *OlCall, msg: [*]const u8, len: usize) callconv(.c) V,
    raise_stopped: *const fn (call: *OlCall) callconv(.c) V,
    arg_error: *const fn (call: *OlCall, i: usize, expected: [*]const u8, len: usize) callconv(.c) V,
    should_stop: *const fn (call: *OlCall) callconv(.c) bool,
    alloc: *const fn (call: *OlCall, size: usize, alignment: usize) callconv(.c) ?[*]u8,

    kind: *const fn (v: *const OlValue) callconv(.c) u32,
    type_name: *const fn (v: *const OlValue, len: *usize) callconv(.c) [*]const u8,
    get_bool: *const fn (v: *const OlValue) callconv(.c) bool,
    get_int: *const fn (v: *const OlValue) callconv(.c) i64,
    get_float: *const fn (v: *const OlValue) callconv(.c) f64,
    get_str: *const fn (v: *const OlValue, len: *usize) callconv(.c) [*]const u8,
    len: *const fn (v: *const OlValue) callconv(.c) usize,
    at: *const fn (v: *const OlValue, i: usize) callconv(.c) *const OlValue,
    map_key: *const fn (v: *const OlValue, i: usize, len: *usize) callconv(.c) [*]const u8,
    map_get: *const fn (v: *const OlValue, key: [*]const u8, len: usize) callconv(.c) V,
    inner: *const fn (v: *const OlValue) callconv(.c) *const OlValue,
    object_data: *const fn (v: *const OlValue, ty: *const OlType) callconv(.c) ?*anyopaque,

    unit: *const fn (call: *OlCall) callconv(.c) V,
    boolean: *const fn (call: *OlCall, b: bool) callconv(.c) V,
    int_: *const fn (call: *OlCall, i: i64) callconv(.c) V,
    float_: *const fn (call: *OlCall, x: f64) callconv(.c) V,
    str_: *const fn (call: *OlCall, s: [*]const u8, len: usize) callconv(.c) V,
    bytes: *const fn (call: *OlCall, s: [*]const u8, len: usize) callconv(.c) V,
    list: *const fn (call: *OlCall) callconv(.c) V,
    tuple: *const fn (call: *OlCall) callconv(.c) V,
    map: *const fn (call: *OlCall) callconv(.c) V,
    push: *const fn (seq: *const OlValue, item: *const OlValue) callconv(.c) bool,
    put: *const fn (map: *const OlValue, key: [*]const u8, len: usize, value: *const OlValue) callconv(.c) bool,
    ok: *const fn (call: *OlCall, v: *const OlValue) callconv(.c) V,
    err: *const fn (call: *OlCall, v: *const OlValue) callconv(.c) V,
    object: *const fn (call: *OlCall, ty: *const OlType, data: *anyopaque) callconv(.c) V,

    text_write: *const fn (out: *OlText, s: [*]const u8, len: usize) callconv(.c) void,
};

/// The table olang handed the module at start.
var api: *const OlApi = undefined;

// ------------------------------------------------------ what Zig code sees

/// Memory for values of the module's own types: they outlive the call
/// that made them, and olang frees them through the type's `deinit`.
pub const allocator: std.mem.Allocator = std.heap.smp_allocator;

/// The call: pass `cx: *ol.Ctx` as any parameter to have it.
pub const Ctx = struct {
    call: *OlCall,

    /// Whether the program asked this call to stop (Ctrl-C, a budget
    /// that ran out, a cancelled task). A long loop asks every thousand
    /// or so steps and returns `error.Stopped` when it is true.
    pub fn shouldStop(cx: *Ctx) bool {
        return api.should_stop(cx.call);
    }

    /// Raise an error in the program with this message: `return
    /// cx.raise("width must be 1 to {d}, got {d}", .{ max, w });`. olang
    /// puts the function's name in front of it.
    pub fn raise(cx: *Ctx, comptime fmt: []const u8, args: anytype) error{Raised} {
        var buf: [1024]u8 = undefined;
        const msg = std.fmt.bufPrint(&buf, fmt, args) catch blk: {
            const tail = "...";
            @memcpy(buf[buf.len - tail.len ..], tail);
            break :blk buf[0..];
        };
        _ = api.raise(cx.call, msg.ptr, msg.len);
        return error.Raised;
    }

    /// Memory that lives until the call returns: for scratch space and
    /// results olang copies (strings, lists).
    pub fn arena(cx: *Ctx) std.mem.Allocator {
        return .{ .ptr = cx.call, .vtable = &arena_vtable };
    }
};

const arena_vtable: std.mem.Allocator.VTable = .{
    .alloc = arenaAlloc,
    .resize = std.mem.Allocator.noResize,
    .remap = std.mem.Allocator.noRemap,
    .free = std.mem.Allocator.noFree,
};

fn arenaAlloc(ctx: *anyopaque, len: usize, alignment: std.mem.Alignment, ret_addr: usize) ?[*]u8 {
    _ = ret_addr;
    return api.alloc(@ptrCast(ctx), len, alignment.toByteUnits());
}

/// olang's `Bytes`, as a parameter or a result. (A `[]const u8` is a
/// `String`.)
pub const Bytes = struct { data: []const u8 };

/// A result the program handles: `Ok(value)` or `Err(e)`. (An error
/// returned from a Zig function raises instead.)
pub fn Result(comptime T: type, comptime E: type) type {
    return union(enum) {
        ok: T,
        err: E,
        pub const olang_result = true;
    };
}

/// Any olang value, unconverted, to read by hand.
pub const Value = struct {
    v: *const OlValue,

    pub fn kind(self: Value) Kind {
        return @fromBackingInt(@intCast(api.kind(self.v)));
    }
    /// What `typeof` says of it.
    pub fn typeName(self: Value) []const u8 {
        var n: usize = 0;
        const p = api.type_name(self.v, &n);
        return p[0..n];
    }
    pub fn asBool(self: Value) ?bool {
        return if (self.kind() == .bool) api.get_bool(self.v) else null;
    }
    pub fn asInt(self: Value) ?i64 {
        return if (self.kind() == .int) api.get_int(self.v) else null;
    }
    /// A Float, or an Int as a float.
    pub fn asFloat(self: Value) ?f64 {
        return switch (self.kind()) {
            .float, .int => api.get_float(self.v),
            else => null,
        };
    }
    /// A String's text (UTF-8), borrowed for the call.
    pub fn asStr(self: Value) ?[]const u8 {
        if (self.kind() != .str) return null;
        var n: usize = 0;
        const p = api.get_str(self.v, &n);
        return p[0..n];
    }
    /// A Bytes' contents, borrowed for the call.
    pub fn asBytes(self: Value) ?[]const u8 {
        if (self.kind() != .bytes) return null;
        var n: usize = 0;
        const p = api.get_str(self.v, &n);
        return p[0..n];
    }
    /// Items of a list or tuple, entries of a map.
    pub fn len(self: Value) usize {
        return api.len(self.v);
    }
    /// The `i`th item of a list or tuple, or value of a map.
    pub fn at(self: Value, i: usize) Value {
        return .{ .v = api.at(self.v, i) };
    }
    /// The `i`th key of a map.
    pub fn key(self: Value, i: usize) []const u8 {
        var n: usize = 0;
        const p = api.map_key(self.v, i, &n);
        return p[0..n];
    }
    /// A map's value at `k`.
    pub fn get(self: Value, k: []const u8) ?Value {
        const p = api.map_get(self.v, k.ptr, k.len) orelse return null;
        return .{ .v = p };
    }
    /// What is inside an `Ok` or an `Err`.
    pub fn inner(self: Value) Value {
        return .{ .v = api.inner(self.v) };
    }
};

/// Where a type's `display` writes.
pub const Text = struct {
    out: *OlText,

    pub fn write(self: Text, s: []const u8) void {
        api.text_write(self.out, s.ptr, s.len);
    }

    pub fn print(self: Text, comptime fmt: []const u8, args: anytype) void {
        var buf: [512]u8 = undefined;
        if (std.fmt.bufPrint(&buf, fmt, args)) |s| {
            self.write(s);
        } else |_| {
            const s = std.fmt.allocPrint(allocator, fmt, args) catch return self.write("...");
            defer allocator.free(s);
            self.write(s);
        }
    }
};

// ---------------------------------------------------- the module's types

/// Whether `T` is one of a module's own types: a struct with
/// `pub const olang_name = "Name";`.
pub inline fn isObject(comptime T: type) bool {
    return switch (@typeInfo(T)) {
        .@"struct", .@"union", .@"enum" => @hasDecl(T, "olang_name"),
        .@"opaque" => @hasDecl(T, "olang_name"),
        else => false,
    };
}

/// The `OlType` olang knows `T` by: its name, its fields, and what its
/// optional `display`, `eql`, `hash` and `deinit` do.
pub fn typeOf(comptime T: type) *const OlType {
    return &TypeDesc(T).desc;
}

fn TypeDesc(comptime T: type) type {
    return struct {
        const names = fieldNames(T);
        const name_ptrs: [names.len][*:0]const u8 = blk: {
            var out: [names.len][*:0]const u8 = undefined;
            for (names, 0..) |n, i| out[i] = n.ptr;
            break :blk out;
        };
        const desc: OlType = .{
            .name = @as([:0]const u8, T.olang_name).ptr,
            .fields = if (names.len == 0) null else &name_ptrs,
            .nfields = names.len,
            .drop = dropFn,
            .display = if (@hasDecl(T, "display")) displayFn else null,
            .equals = if (@hasDecl(T, "eql")) equalsFn else null,
            .hash = if (@hasDecl(T, "hash")) hashFn else null,
            .field = if (names.len == 0) null else fieldFn,
            .confined = @hasDecl(T, "olang_confined") and T.olang_confined,
        };

        fn dropFn(data: *anyopaque) callconv(.c) void {
            const p: *T = @ptrCast(@alignCast(data));
            if (@hasDecl(T, "deinit")) p.deinit();
            allocator.destroy(p);
        }
        fn displayFn(data: *const anyopaque, out: *OlText) callconv(.c) void {
            const p: *const T = @ptrCast(@alignCast(data));
            p.display(Text{ .out = out });
        }
        fn equalsFn(a: *const anyopaque, b: *const anyopaque) callconv(.c) bool {
            const x: *const T = @ptrCast(@alignCast(a));
            const y: *const T = @ptrCast(@alignCast(b));
            return x.eql(y);
        }
        fn hashFn(data: *const anyopaque, out: *u64) callconv(.c) bool {
            const p: *const T = @ptrCast(@alignCast(data));
            out.* = p.hash();
            return true;
        }
        fn fieldFn(data: *const anyopaque, name_ptr: [*]const u8, len: usize, call: *OlCall) callconv(.c) V {
            const p: *const T = @ptrCast(@alignCast(data));
            const want = name_ptr[0..len];
            inline for (names) |n| {
                if (std.mem.eql(u8, want, n)) return toValue(call, @field(p.*, n));
            }
            return null;
        }
    };
}

/// The fields `value.name` reads: `olang_fields` when the type names
/// them, else every field of a type olang can show.
fn fieldNames(comptime T: type) []const [:0]const u8 {
    if (@hasDecl(T, "olang_fields")) {
        const given = T.olang_fields;
        var out: [given.len][:0]const u8 = undefined;
        for (given, 0..) |n, i| out[i] = n;
        const final = out;
        return &final;
    }
    if (@typeInfo(T) != .@"struct") return &.{};
    const info = @typeInfo(T).@"struct";
    var out: [info.field_names.len][:0]const u8 = undefined;
    var n = 0;
    for (info.field_names, info.field_types) |fname, FT| {
        if (isPlain(FT)) {
            out[n] = fname;
            n += 1;
        }
    }
    const final = out[0..n].*;
    return &final;
}

/// A type olang shows as a field by default: a number, a bool or text.
inline fn isPlain(comptime T: type) bool {
    return switch (@typeInfo(T)) {
        .bool, .int, .float => true,
        .pointer => |p| p.size == .slice and p.child == u8 and p.attrs.@"const",
        else => false,
    };
}

// ----------------------------------------------------------- conversions

/// How an argument error names `T`, as olang names its types.
pub fn expected(comptime T: type) []const u8 {
    if (T == []const u8) return "String";
    if (T == Bytes) return "Bytes";
    if (T == Value) return "a value";
    if (T == i64) return "Int";
    return switch (@typeInfo(T)) {
        .bool => "Bool",
        .int => std.fmt.comptimePrint("Int in {d}..={d}", .{ std.math.minInt(T), std.math.maxInt(T) }),
        .float => "Float",
        .optional => |o| comptime expected(o.child) ++ " or ()",
        .pointer => |p| if (p.size == .slice)
            "List of " ++ comptime expected(p.child)
        else if (isObject(p.child))
            p.child.olang_name
        else
            @compileError("olang_ext: a parameter of type " ++ @typeName(T) ++ " cannot come from olang"),
        .@"struct" => |s| if (s.is_tuple) blk: {
            var text: []const u8 = "(";
            for (s.field_types, 0..) |FT, i| {
                text = text ++ (if (i > 0) ", " else "") ++ comptime expected(FT);
            }
            break :blk text ++ ")";
        } else @compileError("olang_ext: a parameter of type " ++ @typeName(T) ++ " cannot come from olang"),
        else => @compileError("olang_ext: a parameter of type " ++ @typeName(T) ++ " cannot come from olang"),
    };
}

/// An olang value as `T`, or null when it is not one. Slices are made
/// in the call's memory, and text is borrowed: both last for the call.
pub fn fromValue(comptime T: type, call: *OlCall, v: *const OlValue) ?T {
    const val: Value = .{ .v = v };
    if (T == Value) return val;
    if (T == []const u8) return val.asStr();
    if (T == Bytes) return if (val.asBytes()) |b| .{ .data = b } else null;
    switch (@typeInfo(T)) {
        .bool => return val.asBool(),
        .int => return std.math.cast(T, val.asInt() orelse return null),
        .float => return @floatCast(val.asFloat() orelse return null),
        .optional => |o| {
            if (val.kind() == .unit) return @as(T, null);
            return @as(T, fromValue(o.child, call, v) orelse return null);
        },
        .pointer => |p| {
            if (p.size == .slice) {
                if (val.kind() != .list) return null;
                const n = val.len();
                const raw = api.alloc(call, @sizeOf(p.child) * n, @alignOf(p.child)) orelse return null;
                const items: [*]p.child = @ptrCast(@alignCast(raw));
                for (0..n) |i| items[i] = fromValue(p.child, call, api.at(v, i)) orelse return null;
                return items[0..n];
            }
            if (isObject(p.child)) {
                const data = api.object_data(v, typeOf(p.child)) orelse return null;
                return @ptrCast(@alignCast(data));
            }
            @compileError("olang_ext: a parameter of type " ++ @typeName(T) ++ " cannot come from olang");
        },
        .@"struct" => |s| {
            if (!s.is_tuple) @compileError("olang_ext: a parameter of type " ++ @typeName(T) ++ " cannot come from olang");
            if (val.kind() != .tuple or val.len() != s.field_types.len) return null;
            var out: T = undefined;
            inline for (s.field_types, 0..) |FT, i| {
                out[i] = fromValue(FT, call, api.at(v, i)) orelse return null;
            }
            return out;
        },
        else => @compileError("olang_ext: a parameter of type " ++ @typeName(T) ++ " cannot come from olang"),
    }
}

/// `x` as an olang value made in `call`, or null when it raised (an
/// integer out of range, text that is not UTF-8, memory that ran out).
pub fn toValue(call: *OlCall, x: anytype) V {
    const T = @TypeOf(x);
    if (T == Value) return x.v;
    if (T == Bytes) return api.bytes(call, x.data.ptr, x.data.len);
    switch (@typeInfo(T)) {
        .void => return api.unit(call),
        .bool => return api.boolean(call, x),
        .comptime_int => return api.int_(call, x),
        .comptime_float => return api.float_(call, x),
        .int => {
            const i = std.math.cast(i64, x) orelse
                return raiseText(call, "returned an integer outside olang's Int");
            return api.int_(call, i);
        },
        .float => return api.float_(call, @floatCast(x)),
        .optional => return if (x) |inner| toValue(call, inner) else api.unit(call),
        .error_union => {
            const ok = x catch |e| return raiseError(call, e);
            return toValue(call, ok);
        },
        .pointer => |p| {
            switch (p.size) {
                .slice => {
                    if (p.child == u8) return api.str_(call, x.ptr, x.len);
                    return listOf(call, x);
                },
                .one => switch (@typeInfo(p.child)) {
                    // a string literal, or a pointer to an array
                    .array => |a| {
                        if (a.child == u8) return api.str_(call, x, a.len);
                        return listOf(call, x);
                    },
                    else => return toValue(call, x.*),
                },
                else => @compileError("olang_ext: a result of type " ++ @typeName(T) ++ " cannot go to olang"),
            }
        },
        .array => |a| {
            if (a.child == u8) return api.str_(call, &x, x.len);
            return listOf(call, &x);
        },
        .@"struct" => |s| {
            if (isObject(T)) {
                const p = allocator.create(T) catch return raiseText(call, "out of memory");
                p.* = x;
                return api.object(call, typeOf(T), p);
            }
            if (s.is_tuple) {
                const t = api.tuple(call) orelse return null;
                inline for (0..s.field_types.len) |i| {
                    const item = toValue(call, x[i]) orelse return null;
                    _ = api.push(t, item);
                }
                return t;
            }
            // a plain struct is a map of its fields
            const m = api.map(call) orelse return null;
            inline for (s.field_names) |n| {
                const item = toValue(call, @field(x, n)) orelse return null;
                _ = api.put(m, n.ptr, n.len, item);
            }
            return m;
        },
        .@"union" => {
            if (@hasDecl(T, "olang_result")) {
                return switch (x) {
                    .ok => |v| api.ok(call, toValue(call, v) orelse return null),
                    .err => |e| api.err(call, toValue(call, e) orelse return null),
                };
            }
            if (isObject(T)) {
                const p = allocator.create(T) catch return raiseText(call, "out of memory");
                p.* = x;
                return api.object(call, typeOf(T), p);
            }
            @compileError("olang_ext: a result of type " ++ @typeName(T) ++ " cannot go to olang");
        },
        .error_set => return raiseError(call, x),
        else => @compileError("olang_ext: a result of type " ++ @typeName(T) ++ " cannot go to olang"),
    }
}

fn listOf(call: *OlCall, xs: anytype) V {
    const l = api.list(call) orelse return null;
    for (xs) |item| {
        const v = toValue(call, item) orelse return null;
        _ = api.push(l, v);
    }
    return l;
}

fn raiseText(call: *OlCall, msg: []const u8) V {
    return api.raise(call, msg.ptr, msg.len);
}

/// An error a Zig function returned, raised: `error.Raised` already was
/// (by `cx.raise`), `error.Stopped` stops, and any other is its name.
fn raiseError(call: *OlCall, e: anyerror) V {
    if (e == error.Raised) return null;
    if (e == error.Stopped) return api.raise_stopped(call);
    if (e == error.OutOfMemory) return raiseText(call, "out of memory");
    return raiseText(call, @errorName(e));
}

// ------------------------------------------------------------ the export

/// Export the namespace `Ns` as an olang module: call it in a top-level
/// `comptime` block. `opts` has `.name` (the olang module's name), and
/// may have `.doc`, `.caps` (what every function touches: "fs.read",
/// "fs", "net", "db", "proc", "env"), `.types` (the module's own types)
/// and `.funcs`, a struct of one entry per function with `.params`,
/// `.doc` and `.caps`.
pub fn exportModule(comptime Ns: type, comptime opts: anytype) void {
    const M = Exported(Ns, opts);
    @export(&M.entry, .{ .name = "olang_ext_module_" ++ opts.name });
}

fn Exported(comptime Ns: type, comptime opts: anytype) type {
    return struct {
        const fn_names = functionNames(Ns);
        const meta = if (@hasField(@TypeOf(opts), "funcs")) opts.funcs else .{};

        comptime {
            for (@typeInfo(@TypeOf(meta)).@"struct".field_names) |n| {
                if (!@hasDecl(Ns, n) or @typeInfo(@TypeOf(@field(Ns, n))) != .@"fn")
                    @compileError("olang_ext: .funcs names `" ++ n ++ "`, which is not a pub fn of " ++ @typeName(Ns));
            }
        }

        const funcs: [fn_names.len]OlFunc = blk: {
            var out: [fn_names.len]OlFunc = undefined;
            for (fn_names, 0..) |n, i| {
                const f = @field(Ns, n);
                const m = if (@hasField(@TypeOf(meta), n)) @field(meta, n) else .{};
                const params = paramNames(opts.name ++ "." ++ n, @TypeOf(f), m);
                const caps = cStrings(if (@hasField(@TypeOf(m), "caps")) m.caps else .{});
                out[i] = .{
                    .name = n.ptr,
                    .params = if (params.len == 0) null else params.ptr,
                    .nparams = params.len,
                    .caps = if (caps.len == 0) null else caps.ptr,
                    .ncaps = caps.len,
                    .doc = if (@hasField(@TypeOf(m), "doc")) @as([:0]const u8, m.doc).ptr else null,
                    .call = Thunk(f).call,
                };
            }
            break :blk out;
        };

        const module_caps = cStrings(if (@hasField(@TypeOf(opts), "caps")) opts.caps else .{});

        const types_list = if (@hasField(@TypeOf(opts), "types")) opts.types else .{};
        const types: [types_list.len]*const OlType = blk: {
            var out: [types_list.len]*const OlType = undefined;
            for (types_list, 0..) |T, i| {
                if (!isObject(T)) @compileError("olang_ext: " ++ @typeName(T) ++ " in .types needs `pub const olang_name = \"Name\";`");
                out[i] = typeOf(T);
            }
            break :blk out;
        };

        const desc: OlModule = .{
            .api_major = api_version[0],
            .api_minor = api_version[1],
            .name = @as([:0]const u8, opts.name).ptr,
            .doc = if (@hasField(@TypeOf(opts), "doc")) @as([:0]const u8, opts.doc).ptr else null,
            .caps = if (module_caps.len == 0) null else module_caps.ptr,
            .ncaps = module_caps.len,
            .funcs = if (funcs.len == 0) null else &funcs,
            .nfuncs = funcs.len,
            .types = if (types.len == 0) null else &types,
            .ntypes = types.len,
        };

        fn entry(table: *const OlApi) callconv(.c) *const OlModule {
            api = table;
            return &desc;
        }
    };
}

/// The names of `Ns`'s `pub fn`s, in order.
fn functionNames(comptime Ns: type) []const [:0]const u8 {
    const decls = @typeInfo(Ns).@"struct".decl_names;
    var out: [decls.len][:0]const u8 = undefined;
    var n = 0;
    for (decls) |d| {
        if (@typeInfo(@TypeOf(@field(Ns, d))) == .@"fn") {
            out[n] = d;
            n += 1;
        }
    }
    const final = out[0..n].*;
    return &final;
}

/// How many of `F`'s parameters are arguments (not `*Ctx`).
fn arity(comptime F: type) usize {
    var n = 0;
    for (@typeInfo(F).@"fn".param_types) |PT| {
        if (PT.? != *Ctx) n += 1;
    }
    return n;
}

fn paramNames(comptime full: []const u8, comptime F: type, comptime m: anytype) []const [*:0]const u8 {
    const n = arity(F);
    const given = if (@hasField(@TypeOf(m), "params")) m.params else .{};
    if (given.len != n) {
        @compileError(std.fmt.comptimePrint(
            "olang_ext: {s} takes {d} argument(s); name them in .funcs: .{s} = .{{ .params = .{{ ... }} }} (it names {d})",
            .{ full, n, full[std.mem.indexOfScalar(u8, full, '.').? + 1 ..], given.len },
        ));
    }
    return cStrings(given);
}

fn cStrings(comptime list: anytype) []const [*:0]const u8 {
    var out: [list.len][*:0]const u8 = undefined;
    for (list, 0..) |s, i| out[i] = @as([:0]const u8, s).ptr;
    const final = out;
    return &final;
}

/// The C function olang calls for `f`: converts each argument, calls
/// `f`, converts what it returns.
fn Thunk(comptime f: anytype) type {
    const F = @TypeOf(f);
    const info = @typeInfo(F).@"fn";
    return struct {
        fn call(c: *OlCall) callconv(.c) V {
            var cx: Ctx = .{ .call = c };
            var args: std.meta.ArgsTuple(F) = undefined;
            comptime var ai: usize = 0;
            inline for (info.param_types, 0..) |PT, i| {
                const T = PT.?;
                if (T == *Ctx) {
                    args[i] = &cx;
                } else {
                    const v = api.arg(c, ai);
                    args[i] = fromValue(T, c, v) orelse {
                        const e = comptime expected(T);
                        return api.arg_error(c, ai, e.ptr, e.len);
                    };
                    ai += 1;
                }
            }
            const r = @call(.auto, f, args);
            return toValue(c, r);
        }
    };
}
