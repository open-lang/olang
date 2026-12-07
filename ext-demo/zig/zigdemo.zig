//! zigdemo: every way a value crosses between olang and Zig, for the
//! tests (`make test-zig`).

const std = @import("std");
const ol = @import("olang_ext");

pub const Point = struct {
    pub const olang_name = "Point";

    x: i64,
    y: i64,

    pub fn display(self: *const Point, out: ol.Text) void {
        out.print("Point({d}, {d})", .{ self.x, self.y });
    }
    pub fn eql(self: *const Point, other: *const Point) bool {
        return self.x == other.x and self.y == other.y;
    }
    pub fn hash(self: *const Point) u64 {
        return @as(u64, @bitCast(self.x)) *% 31 +% @as(u64, @bitCast(self.y));
    }
};

pub const zigdemo = struct {
    /// Busy until asked to stop.
    pub fn spin(cx: *ol.Ctx) !void {
        var n: u64 = 0;
        while (true) {
            n +%= 1;
            if (n % 4096 == 0 and cx.shouldStop()) return error.Stopped;
        }
    }

    /// An expected failure is a value: Ok or Err.
    pub fn parse_int(s: []const u8) ol.Result(i64, []const u8) {
        const t = std.mem.trim(u8, s, " ");
        const n = std.fmt.parseInt(i64, t, 10) catch return .{ .err = "not a number" };
        return .{ .ok = n };
    }

    /// Bytes back to front.
    pub fn reverse(cx: *ol.Ctx, b: ol.Bytes) !ol.Bytes {
        const out = try cx.arena().alloc(u8, b.data.len);
        for (b.data, 0..) |c, i| out[b.data.len - 1 - i] = c;
        return .{ .data = out };
    }

    /// A tuple in, a tuple out.
    pub fn swap(t: struct { i64, []const u8 }) struct { []const u8, i64 } {
        return .{ t[1], t[0] };
    }

    /// A struct comes back as a map.
    pub fn stats(xs: []const f64) struct { min: f64, max: f64, n: usize } {
        var lo = std.math.inf(f64);
        var hi = -std.math.inf(f64);
        for (xs) |x| {
            lo = @min(lo, x);
            hi = @max(hi, x);
        }
        return .{ .min = lo, .max = hi, .n = xs.len };
    }

    pub fn bump(x: i64, by: ?i64) i64 {
        return x + (by orelse 1);
    }

    /// A narrow integer: out of range raises.
    pub fn double_byte(x: u8) u16 {
        return @as(u16, x) * 2;
    }

    /// Any value, read by hand.
    pub fn describe(v: ol.Value) ![]const u8 {
        return switch (v.kind()) {
            .map => if (v.get("name")) |n| n.asStr() orelse "a map" else "a map",
            .list => "a list",
            else => v.typeName(),
        };
    }

    pub fn mean(xs: []const f64) ?f64 {
        if (xs.len == 0) return null;
        var s: f64 = 0;
        for (xs) |x| s += x;
        return s / @as(f64, @floatFromInt(xs.len));
    }

    /// Declares `env`: the capability gate applies.
    pub fn home() []const u8 {
        return "home";
    }

    /// A Zig error raises with its name.
    pub fn fail() !void {
        return error.NotReady;
    }

    pub fn point(x: i64, y: i64) Point {
        return .{ .x = x, .y = y };
    }

    /// A method: the first parameter takes the type.
    pub fn moved(p: *const Point, dx: i64) Point {
        return .{ .x = p.x + dx, .y = p.y };
    }
};

comptime {
    ol.exportModule(zigdemo, .{
        .name = "zigdemo",
        .doc = "Values crossing between olang and Zig.",
        .types = .{Point},
        .funcs = .{
            .parse_int = .{ .params = .{"s"} },
            .reverse = .{ .params = .{"b"} },
            .swap = .{ .params = .{"t"} },
            .stats = .{ .params = .{"xs"} },
            .bump = .{ .params = .{ "x", "by?" } },
            .double_byte = .{ .params = .{"x"} },
            .describe = .{ .params = .{"v"} },
            .mean = .{ .params = .{"xs"} },
            .home = .{ .caps = .{"env"}, .doc = "Declares env." },
            .point = .{ .params = .{ "x", "y" } },
            .moved = .{ .params = .{ "p", "dx" } },
        },
    });
}
