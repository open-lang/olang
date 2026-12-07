//! strdist: how far apart two strings are, and the nearest of many.
//!
//! olang's first Zig extension. Distances are counted in Unicode code
//! points, so "café" and "cafe" are one edit apart, not two.

const std = @import("std");
const ol = @import("olang_ext");

/// A word list made once and searched many times: `strdist.index(words)`.
pub const Index = struct {
    pub const olang_name = "Index";
    pub const olang_fields = .{"size"};

    words: [][]const u8,
    size: i64,

    pub fn display(self: *const Index, out: ol.Text) void {
        out.print("Index({d} words)", .{self.size});
    }

    pub fn deinit(self: *Index) void {
        for (self.words) |w| ol.allocator.free(w);
        ol.allocator.free(self.words);
    }
};

pub const strdist = struct {
    /// The fewest single-character insertions, deletions and
    /// substitutions that turn `a` into `b`.
    pub fn levenshtein(cx: *ol.Ctx, a: []const u8, b: []const u8) !i64 {
        const x = try codepoints(cx, a);
        const y = try codepoints(cx, b);
        return @intCast(try edits(cx, x, y, null));
    }

    /// Levenshtein with the swap of two neighbours counted as one edit.
    pub fn damerau(cx: *ol.Ctx, a: []const u8, b: []const u8) !i64 {
        const x = try codepoints(cx, a);
        const y = try codepoints(cx, b);
        return @intCast(try osa(cx, x, y));
    }

    /// The number of positions at which two equally long strings differ.
    pub fn hamming(cx: *ol.Ctx, a: []const u8, b: []const u8) !i64 {
        const x = try codepoints(cx, a);
        const y = try codepoints(cx, b);
        if (x.len != y.len) return cx.raise("lengths differ: {d} and {d}", .{ x.len, y.len });
        var n: i64 = 0;
        for (x, y) |p, q| n += @intFromBool(p != q);
        return n;
    }

    /// Jaro-Winkler similarity, from 0.0 (nothing alike) to 1.0 (equal).
    pub fn jaro_winkler(cx: *ol.Ctx, a: []const u8, b: []const u8) !f64 {
        const x = try codepoints(cx, a);
        const y = try codepoints(cx, b);
        return jw(cx, x, y);
    }

    /// An index of `words` to search with `closest`.
    pub fn index(words: []const []const u8) !Index {
        const owned = try ol.allocator.alloc([]const u8, words.len);
        var made: usize = 0;
        errdefer {
            for (owned[0..made]) |w| ol.allocator.free(w);
            ol.allocator.free(owned);
        }
        for (words) |w| {
            owned[made] = try ol.allocator.dupe(u8, w);
            made += 1;
        }
        return .{ .words = owned, .size = @intCast(words.len) };
    }

    /// The `limit` words of `idx` nearest `query` (5 when no limit is
    /// given), as (word, distance) pairs, nearest first.
    pub fn closest(cx: *ol.Ctx, idx: *const Index, query: []const u8, limit: ?i64) ![]const struct { []const u8, i64 } {
        const want = limit orelse 5;
        if (want < 0) return cx.raise("limit must be 0 or more, got {d}", .{want});
        const q = try codepoints(cx, query);
        const Hit = struct { []const u8, i64 };
        const hits = try cx.arena().alloc(Hit, idx.words.len);
        for (idx.words, 0..) |w, i| {
            if (i % 256 == 0 and cx.shouldStop()) return error.Stopped;
            const cw = try codepoints(cx, w);
            hits[i] = .{ w, @intCast(try edits(cx, q, cw, null)) };
        }
        std.sort.pdq(Hit, hits, {}, struct {
            fn lt(_: void, l: Hit, r: Hit) bool {
                if (l[1] != r[1]) return l[1] < r[1];
                return std.mem.lessThan(u8, l[0], r[0]);
            }
        }.lt);
        return hits[0..@min(hits.len, @as(usize, @intCast(want)))];
    }
};

comptime {
    ol.exportModule(strdist, .{
        .name = "strdist",
        .doc = "String distances (Levenshtein, Damerau, Hamming, Jaro-Winkler) and nearest-word search.",
        .types = .{Index},
        .funcs = .{
            .levenshtein = .{ .params = .{ "a", "b" }, .doc = "Insertions, deletions and substitutions that turn a into b." },
            .damerau = .{ .params = .{ "a", "b" }, .doc = "Levenshtein with a swap of neighbours as one edit." },
            .hamming = .{ .params = .{ "a", "b" }, .doc = "Positions at which two equally long strings differ." },
            .jaro_winkler = .{ .params = .{ "a", "b" }, .doc = "Similarity from 0.0 to 1.0." },
            .index = .{ .params = .{"words"}, .doc = "An index of words to search with closest." },
            .closest = .{ .params = .{ "idx", "query", "limit?" }, .doc = "The words nearest query, as (word, distance) pairs." },
        },
    });
}

fn codepoints(cx: *ol.Ctx, s: []const u8) ![]const u21 {
    const out = try cx.arena().alloc(u21, s.len);
    var it = (try std.unicode.Utf8View.init(s)).iterator();
    var n: usize = 0;
    while (it.nextCodepoint()) |c| : (n += 1) out[n] = c;
    return out[0..n];
}

fn edits(cx: *ol.Ctx, a: []const u21, b: []const u21, _: ?usize) !usize {
    const row = try cx.arena().alloc(usize, b.len + 1);
    for (row, 0..) |*r, j| r.* = j;
    for (a, 0..) |ca, i| {
        if (i % 1024 == 1023 and cx.shouldStop()) return error.Stopped;
        var diag = row[0];
        row[0] = i + 1;
        for (b, 0..) |cb, j| {
            const up = row[j + 1];
            row[j + 1] = @min(@min(up + 1, row[j] + 1), diag + @intFromBool(ca != cb));
            diag = up;
        }
    }
    return row[b.len];
}

fn osa(cx: *ol.Ctx, a: []const u21, b: []const u21) !usize {
    const w = b.len + 1;
    const d = try cx.arena().alloc(usize, (a.len + 1) * w);
    for (0..a.len + 1) |i| d[i * w] = i;
    for (0..w) |j| d[j] = j;
    for (1..a.len + 1) |i| {
        if (i % 1024 == 0 and cx.shouldStop()) return error.Stopped;
        for (1..w) |j| {
            const cost = @intFromBool(a[i - 1] != b[j - 1]);
            var v = @min(@min(d[(i - 1) * w + j] + 1, d[i * w + j - 1] + 1), d[(i - 1) * w + j - 1] + cost);
            if (i > 1 and j > 1 and a[i - 1] == b[j - 2] and a[i - 2] == b[j - 1])
                v = @min(v, d[(i - 2) * w + j - 2] + 1);
            d[i * w + j] = v;
        }
    }
    return d[a.len * w + b.len];
}

fn jw(cx: *ol.Ctx, a: []const u21, b: []const u21) !f64 {
    if (a.len == 0 and b.len == 0) return 1.0;
    if (a.len == 0 or b.len == 0) return 0.0;
    const range = (@max(a.len, b.len) / 2) -| 1;
    const am = try cx.arena().alloc(bool, a.len);
    const bm = try cx.arena().alloc(bool, b.len);
    @memset(am, false);
    @memset(bm, false);
    var matches: usize = 0;
    for (a, 0..) |ca, i| {
        const lo = i -| range;
        const hi = @min(i + range + 1, b.len);
        for (lo..hi) |j| {
            if (!bm[j] and b[j] == ca) {
                am[i] = true;
                bm[j] = true;
                matches += 1;
                break;
            }
        }
    }
    if (matches == 0) return 0.0;
    var t: usize = 0;
    var k: usize = 0;
    for (a, 0..) |ca, i| {
        if (!am[i]) continue;
        while (!bm[k]) k += 1;
        if (ca != b[k]) t += 1;
        k += 1;
    }
    const m: f64 = @floatFromInt(matches);
    const jaro = (m / @as(f64, @floatFromInt(a.len)) + m / @as(f64, @floatFromInt(b.len)) + (m - @as(f64, @floatFromInt(t / 2))) / m) / 3.0;
    var prefix: usize = 0;
    while (prefix < @min(4, @min(a.len, b.len)) and a[prefix] == b[prefix]) prefix += 1;
    return jaro + @as(f64, @floatFromInt(prefix)) * 0.1 * (1.0 - jaro);
}
