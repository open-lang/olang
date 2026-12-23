/* olang's native runtime: what a compiled program links against.
 *
 * The compiler pastes this file at the top of every program it emits, so
 * a compiled program is one C translation unit and needs nothing at run
 * time but libc and libm. Everything here keeps olang's semantics: Int
 * arithmetic is checked, a Float is always finite, an index is in range,
 * and every error says what the VM would say.
 */
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <time.h>

#define OL_COLD __attribute__((cold, noinline, noreturn))
#define OL_LIKELY(x) __builtin_expect(!!(x), 1)
#define OL_UNLIKELY(x) __builtin_expect(!!(x), 0)
#define OL_INLINE static inline __attribute__((always_inline))

/* ---- errors ---------------------------------------------------------- */

/* Where an error happened: its line in the low half, and in the high
 * half how many of the program's function frames were live (the failing
 * function's call depth plus one; 0 at the top level). Only a failing
 * path computes it: every check that can fail is given `OL_W(line)`,
 * which reads the depth the function already has in `d_`, so knowing
 * where costs nothing until something goes wrong. */
static uint64_t ol_where;
/* A place in the source is one number: the line in the low 23 bits, the
 * statement's column above them (0: the one ol_src_col has for the line). */
#define OL_P(line, column) ((uint32_t)(line) | (uint32_t)(column) << 23)
#define OL_LINE(place) ((place) & 0x7fffff)
#define OL_COLUMN(place) ((place) >> 23)
#define OL_W(ln) ((((uint64_t)(d_ + 1)) << 32) | (uint32_t)(ln))
#ifndef OL_FILE
#define OL_FILE "program"
#endif

/* The function running at each call depth, written as each one is
 * entered (one store per call). An entry above the failing function's
 * depth may be stale; `ol_where` says how many are live. */
#define OL_MAX_DEPTH 100000
#ifdef OL_ISLAND
/* The place a function calls `callee` at. One it calls at several is not
 * listed: which of them ran is not known. */
struct ol_call { uint32_t callee, place; };
#endif
struct ol_fn {
    const char *name;
    /* Its body has statements of its own; an error in one that has none
     * is placed at the statement that called it. */
    bool located;
#ifdef OL_ISLAND
    /* Its number (0: a lambda written inline), the line it is declared on,
     * and its calls: what the frames of `runtime.last_error()` say. Read
     * only once an error is raised. */
    uint32_t id, declared, n_calls;
    const struct ol_call *calls;
#endif
};
static const struct ol_fn *ol_frames[OL_MAX_DEPTH + 1];
/* A lambda written inline (`map(a..b, f)`), by its `located`. */
__attribute__((unused)) static const struct ol_fn ol_fn_inline[2] = {{"<lambda>", false}, {"<lambda>", true}};
/* The line of the top level's statement while a lambda written inline in
 * it runs, else 0. `olang run` places an error in such a lambda, or in
 * what it calls, at that statement, and lists no functions. */
static uint32_t ol_top_inline;
/* The line of the statement that called into a function with no
 * statements, by the callee's depth. Written only by such calls. */
static uint32_t ol_site[OL_MAX_DEPTH + 1];
/* Whether the function at a depth is called by `any`, `all`, `find` or
 * `col.sort_by`, set by their caller for as long as they run. `olang run`
 * lists no frames from there on for an error it places outside them. */
__attribute__((unused)) static bool ol_unlisted[OL_MAX_DEPTH + 2];

#ifdef OL_ISLAND
/* Inside a boxed program an error goes back to the caller, which raises
 * it as the interpreter would. */
#include <setjmp.h>
static jmp_buf *ol_island_jmp;
/* the frames live when the error was raised: the entry notes the ones
 * above its own for the boxed call stack */
static uint32_t ol_island_frames;
/* the depth the entry's typed code starts at, and the line the error is
 * placed at (0: the boxed caller's statement) */
static uint32_t ol_island_base;
static uint32_t ol_island_line;
/* the frames live at the error, and its place in the innermost */
static uint32_t ol_island_live;
static uint32_t ol_island_raw;
/* The line the function at depth `k` was at: the error's in the innermost,
 * its call of the next one in any other, where it is declared when it is
 * one expression. 0: not known. */
static uint32_t ol_island_line_at(uint32_t k) {
    const struct ol_fn *f = ol_frames[k];
    uint32_t place = 0;
    if (k + 1 == ol_island_live) {
        place = ol_island_raw;
    } else {
        for (uint32_t i = 0; i < f->n_calls; i++) {
            if (f->calls[i].callee == ol_frames[k + 1]->id) place = f->calls[i].place;
        }
    }
    return place || f->located ? OL_LINE(place) : f->declared;
}
#define OL_FRAME_BASE ol_island_base
static const char *ol_island_kind;
static char ol_island_msg[1024];
#else
#define OL_FRAME_BASE 0
#endif

#ifdef OL_SOURCE_LINES
/* ---- the report `olang run` prints for an uncaught error --------------- */
#include <sys/ioctl.h>
#include <unistd.h>

/* Columns a piece of UTF-8 text takes: one a character. */
static size_t ol_text_width(const char *s, size_t n) {
    size_t w = 0;
    for (size_t i = 0; i < n; i++) {
        if (((unsigned char)s[i] & 0xC0) != 0x80) w++;
    }
    return w;
}

static void ol_spaces(size_t n) {
    for (size_t i = 0; i < n; i++) fputc(' ', stderr);
}

/* One line of the message, filled to `width` columns as the report's
 * text wrapping does: words break at spaces, and after a hyphen or a
 * slash between a word and a letter; the first line starts "  × ", the
 * rest "  │ ". */
static void ol_wrap_line(const char *text, size_t len, size_t width, bool *first) {
    struct frag { size_t at, len, w, ws; } frags[512];
    size_t nf = 0, i = 0;
    while (i < len && nf < 512) {
        size_t start = i;
        while (i < len && text[i] != ' ') {
            char c = text[i];
            i++;
            if ((c == '-' || c == '/') && i - 1 > start && i < len &&
                ((text[i] | 32) >= 'a' && (text[i] | 32) <= 'z')) {
                break;
            }
        }
        size_t word_end = i;
        while (i < len && text[i] == ' ') i++;
        frags[nf].at = start;
        frags[nf].len = word_end - start;
        frags[nf].w = ol_text_width(text + start, word_end - start);
        frags[nf].ws = i - word_end;
        nf++;
    }
    size_t indent = 4, line_start = 0, used = 0;
    for (size_t k = 0; k <= nf; k++) {
        bool brk = k == nf || (k > line_start && used + frags[k].w > width - indent);
        if (brk) {
            fputs(*first ? "  \xc3\x97 " : "  \xe2\x94\x82 ", stderr);
            *first = false;
            for (size_t j = line_start; j < k; j++) {
                fwrite(text + frags[j].at, 1, frags[j].len, stderr);
                if (j + 1 < k) ol_spaces(frags[j].ws);
            }
            fputc('\n', stderr);
            if (k == nf) break;
            line_start = k;
            used = 0;
        }
        used += frags[k].w + frags[k].ws;
    }
}

/* A source line as the report shows it: tabs to the next multiple of 4. */
static void ol_put_source(const char *s, size_t upto, size_t *cols) {
    size_t col = 0, i = 0, width = 0;
    for (; s[i]; i++) {
        if (cols && i == upto) { *cols = col; return; }
        if (s[i] == '\t') {
            size_t n = 4 - col % 4;
            if (!cols) ol_spaces(n);
            col += n;
        } else {
            if (((unsigned char)s[i] & 0xC0) != 0x80) col++;
            if (!cols) fputc(s[i], stderr);
        }
    }
    (void)width;
    if (cols) *cols = col;
}

static int ol_digits(uint32_t n) {
    int d = 1;
    while (n >= 10) { n /= 10; d++; }
    return d;
}

static void ol_report(const char *kind, const char *msg, uint32_t place, uint32_t frames) {
    uint32_t line = OL_LINE(place);
    fputs("\n\xe2\x95\x90\xe2\x95\x90\xe2\x95\x90 Execution Error \xe2\x95\x90\xe2\x95\x90\xe2\x95\x90\n", stderr);
    if (!line || line > OL_SOURCE_LINES) {
        fprintf(stderr, "  File: %s\n\n%s%s%s\n\n", OL_FILE, kind ? kind : "", kind ? ": " : "", msg);
        fputs("ERROR: Error executing file: Execution failed\n", stderr);
        return;
    }
    /* the message, wrapped to the terminal's width (stdout's), else 80 */
    size_t term = 80;
    struct winsize ws;
    if (isatty(1) && ioctl(1, TIOCGWINSZ, &ws) == 0 && ws.ws_col > 0) term = ws.ws_col;
    size_t width = term > 6 ? term - 2 : 4;
    char text[2048];
    snprintf(text, sizeof text, "%s%s%s", kind ? kind : "", kind ? ": " : "", msg);
    bool first = true;
    for (const char *p = text;;) {
        const char *nl = strchr(p, '\n');
        size_t n = nl ? (size_t)(nl - p) : strlen(p);
        ol_wrap_line(p, n, width, &first);
        if (!nl) break;
        p = nl + 1;
    }
    /* the file the line is in: a program of several numbers their lines
     * on from one file to the next (ol_file_base) */
    const char *file = OL_FILE;
    uint32_t base = 0, last = OL_SOURCE_LINES;
#ifdef OL_FILES
    for (uint32_t k = 0; k < OL_FILES; k++) {
        if (ol_file_base[k] < line) {
            file = ol_file_name[k];
            base = ol_file_base[k];
            last = k + 1 < OL_FILES ? ol_file_base[k + 1] : OL_SOURCE_LINES;
        }
    }
#endif
    /* the statement's line, one line either side, and a mark under it */
    uint32_t col = OL_COLUMN(place) ? OL_COLUMN(place) : ol_src_col[line - 1] ? ol_src_col[line - 1] : 1;
    uint32_t lo = line > base + 1 ? line - 1 : line;
    uint32_t hi = line < last ? line + 1 : line;
    int dw = ol_digits(hi - base);
    ol_spaces(dw + 2);
    fprintf(stderr, "\xe2\x95\xad\xe2\x94\x80[%s:%u:%u]\n", file, line - base, col);
    for (uint32_t l = lo; l <= hi; l++) {
        fprintf(stderr, " %*u \xe2\x94\x82 ", dw, l - base);
        ol_put_source(ol_src_text[l - 1], 0, NULL);
        fputc('\n', stderr);
        if (l == line) {
            /* the mark's column: the characters before the statement */
            const char *s = ol_src_text[l - 1];
            size_t byte = 0, chars = 0;
            while (s[byte] && chars + 1 < col) {
                byte++;
                while (((unsigned char)s[byte] & 0xC0) == 0x80) byte++;
                chars++;
            }
            size_t vis = 0;
            ol_put_source(s, byte, &vis);
            ol_spaces(dw + 2);
            fputs("\xc2\xb7 ", stderr);
            ol_spaces(vis);
            fputs("\xe2\x96\xb2\n", stderr);
            ol_spaces(dw + 2);
            fputs("\xc2\xb7 ", stderr);
            ol_spaces(vis);
            fputs("\xe2\x95\xb0\xe2\x94\x80\xe2\x94\x80 error occurred here\n", stderr);
        }
    }
    ol_spaces(dw + 2);
    fputs("\xe2\x95\xb0\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\n\n", stderr);
    /* the functions that led here */
    if (frames) {
        fputs("  Call stack (outermost first):\n", stderr);
        for (uint32_t i = 0; i < frames && i <= OL_MAX_DEPTH; i++) {
            fprintf(stderr, "    \xe2\x86\x92 %s\n", ol_frames[i]->name);
        }
        fputs("\n", stderr);
    }
    fputs("ERROR: Error executing file: Execution failed\n", stderr);
}
#endif

OL_COLD static void ol_fail_as(const char *kind, const char *msg) {
    uint32_t line = (uint32_t)ol_where;
    uint32_t frames = (uint32_t)(ol_where >> 32);
#ifdef OL_ISLAND
    const uint32_t live = frames;
    ol_island_live = live;
    ol_island_raw = line;
#endif
    if (ol_top_inline) {
        line = ol_top_inline;
        frames = 0;
    }
    /* A function with no statements of its own places the error at the
     * statement that called into it (through any more such functions). */
    if (frames && !ol_frames[frames - 1]->located) {
        uint32_t k = frames - 1;
        uint32_t listed = ol_unlisted[k] ? k : frames;
        while (k > OL_FRAME_BASE && !ol_frames[k - 1]->located) {
            k--;
            if (ol_unlisted[k]) listed = k;
        }
        line = ol_site[k];
        frames = listed;
    }
#ifdef OL_ISLAND
    if (ol_island_jmp) {
        ol_island_kind = kind;
        ol_island_frames = frames;
        ol_island_line = line;
        snprintf(ol_island_msg, sizeof ol_island_msg, "%s", msg);
        /* the loops left here never clear their marks */
        for (uint32_t k = OL_FRAME_BASE; k <= live; k++) ol_unlisted[k] = false;
        longjmp(*ol_island_jmp, 1);
    }
#endif
    fflush(stdout);
#ifdef OL_SOURCE_LINES
    ol_report(kind, msg, line, frames);
#else
    if (line) {
        fprintf(stderr, "Error: %s%s%s\n  at %s:%u\n", kind ? kind : "", kind ? ": " : "", msg, OL_FILE, OL_LINE(line));
    } else {
        fprintf(stderr, "Error: %s%s%s\n", kind ? kind : "", kind ? ": " : "", msg);
    }
#endif
    /* The program ends here with what its frames hold still alive, as
     * olang's does. _Exit, not exit: nothing is left to flush (stdout is
     * flushed above, stderr is unbuffered), and exit would run the leak
     * checker's handler, which reports those frames' values as leaks.
     * Inside a boxed program the Rust runtime's output may still be
     * buffered, and exit flushes it. */
#ifdef OL_ISLAND
    exit(1);
#else
    _Exit(1);
#endif
}
OL_COLD static void ol_fail(const char *msg) { ol_fail_as("Runtime error", msg); }
/* An error olang names without a kind (`Pattern match failed`): the
 * report says the message alone. */
OL_COLD static void ol_fail_plain(const char *msg) {
#ifdef OL_ISLAND
    if (ol_island_jmp) ol_fail_as("Error", msg);
#endif
    ol_fail_as(NULL, msg);
}

/* Using `()` where a value is needed (a map read of an absent key, most
 * often) is the type error olang raises for it. */
OL_COLD static void ol_fail_binop(const char *op, const char *a, const char *b) {
    char buf[160];
    snprintf(buf, sizeof buf, "Invalid binary operation: cannot apply '%s' to %s and %s", op, a, b);
    ol_fail_as("Type error", buf);
}
OL_COLD static void ol_fail_type(const char *msg) { ol_fail_as("Type error", msg); }
OL_COLD static void ol_fail_cond(const char *a) {
    char buf[256];
    snprintf(buf, sizeof buf,
             "a condition must be a Bool, got %s: say what is meant (`len(xs) > 0`, `x != ()`, `s != \"\"`)", a);
    ol_fail_as("Type error", buf);
}
OL_COLD static void ol_fail_decl(const char *what, const char *want, const char *got) {
    char buf[256];
    snprintf(buf, sizeof buf, "%s expects %s, got %s", what, want, got);
    ol_fail_as("Type error", buf);
}
OL_COLD static void ol_fail_unop(const char *op, const char *a) {
    char buf[128];
    snprintf(buf, sizeof buf, "Invalid unary operation: cannot apply '%s' to %s", op, a);
    ol_fail_as("Type error", buf);
}
#define OL_AT(w) (ol_where = (w))

OL_COLD static void ol_fail_fmt2(const char *fmt, long long a, long long b) {
    char buf[256];
    snprintf(buf, sizeof buf, fmt, a, b);
    ol_fail(buf);
}

#define OL_BIGINT " (bigint.of gives arbitrary precision)"
OL_COLD static void ol_fail_add(void) { ol_fail("Integer overflow in addition" OL_BIGINT); }
OL_COLD static void ol_fail_sub(void) { ol_fail("Integer overflow in subtraction" OL_BIGINT); }
OL_COLD static void ol_fail_mul(void) { ol_fail("Integer overflow in multiplication" OL_BIGINT); }
OL_COLD static void ol_fail_div(void) { ol_fail("Integer overflow in division" OL_BIGINT); }
OL_COLD static void ol_fail_mod(void) { ol_fail("Integer overflow in modulo" OL_BIGINT); }
OL_COLD static void ol_fail_neg(void) { ol_fail("Integer overflow in negation" OL_BIGINT); }
OL_COLD static void ol_fail_div0(void) { ol_fail("Division by zero"); }
OL_COLD static void ol_fail_mod0(void) { ol_fail("Modulo by zero"); }
OL_COLD static void ol_fail_fover(const char *op) {
    char buf[128];
    snprintf(buf, sizeof buf, "Float overflow in %s (the result is not a finite number)", op);
    ol_fail(buf);
}

/* ---- call depth -------------------------------------------------------- */

static int64_t ol_depth;
OL_COLD static void ol_fail_depth(void) {
    ol_fail("Maximum call depth (100000) exceeded - possible infinite recursion or very deep call stack");
}

/* ---- Int --------------------------------------------------------------- */

OL_INLINE int64_t ol_iadd(int64_t a, int64_t b, uint64_t ln) {
    int64_t r;
    if (OL_UNLIKELY(__builtin_add_overflow(a, b, &r))) { OL_AT(ln); ol_fail_add(); }
    return r;
}
OL_INLINE int64_t ol_isub(int64_t a, int64_t b, uint64_t ln) {
    int64_t r;
    if (OL_UNLIKELY(__builtin_sub_overflow(a, b, &r))) { OL_AT(ln); ol_fail_sub(); }
    return r;
}
OL_INLINE int64_t ol_imul(int64_t a, int64_t b, uint64_t ln) {
    int64_t r;
    if (OL_UNLIKELY(__builtin_mul_overflow(a, b, &r))) { OL_AT(ln); ol_fail_mul(); }
    return r;
}
/* `a * k` for a constant k: it overflows exactly when `a` is outside
 * [lo, hi], which the compiler works out. One unsigned compare, which the
 * C compiler can combine with the arithmetic around it (`3 * n + 1`
 * becomes one lea), where the overflow flag of a multiply cannot. */
OL_INLINE int64_t ol_imul_k(int64_t a, int64_t k, int64_t lo, int64_t hi, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)a - (uint64_t)lo > (uint64_t)hi - (uint64_t)lo)) { OL_AT(ln); ol_fail_mul(); }
    return (int64_t)((uint64_t)a * (uint64_t)k);
}
OL_INLINE int64_t ol_idiv(int64_t a, int64_t b, uint64_t ln) {
    if (OL_UNLIKELY(b == 0)) { OL_AT(ln); ol_fail_div0(); }
    if (OL_UNLIKELY(a == INT64_MIN && b == -1)) { OL_AT(ln); ol_fail_div(); }
    return a / b;
}
OL_INLINE int64_t ol_imod(int64_t a, int64_t b, uint64_t ln) {
    if (OL_UNLIKELY(b == 0)) { OL_AT(ln); ol_fail_mod0(); }
    if (OL_UNLIKELY(a == INT64_MIN && b == -1)) { OL_AT(ln); ol_fail_mod(); }
    return a % b;
}
OL_INLINE int64_t ol_ineg(int64_t a, uint64_t ln) {
    if (OL_UNLIKELY(a == INT64_MIN)) { OL_AT(ln); ol_fail_neg(); }
    return -a;
}

/* ---- Float: always finite ---------------------------------------------- */

OL_INLINE double ol_fadd(double a, double b, uint64_t ln) {
    double r = a + b;
    if (OL_UNLIKELY(!isfinite(r))) { OL_AT(ln); ol_fail_fover("addition"); }
    return r;
}
OL_INLINE double ol_fsub(double a, double b, uint64_t ln) {
    double r = a - b;
    if (OL_UNLIKELY(!isfinite(r))) { OL_AT(ln); ol_fail_fover("subtraction"); }
    return r;
}
OL_INLINE double ol_fmul(double a, double b, uint64_t ln) {
    double r = a * b;
    if (OL_UNLIKELY(!isfinite(r))) { OL_AT(ln); ol_fail_fover("multiplication"); }
    return r;
}
OL_INLINE double ol_fdiv(double a, double b, uint64_t ln) {
    if (OL_UNLIKELY(b == 0.0)) { OL_AT(ln); ol_fail_div0(); }
    double r = a / b;
    if (OL_UNLIKELY(!isfinite(r))) { OL_AT(ln); ol_fail_fover("division"); }
    return r;
}
OL_INLINE double ol_fmod(double a, double b, uint64_t ln) {
    if (OL_UNLIKELY(b == 0.0)) { OL_AT(ln); ol_fail_mod0(); }
    return fmod(a, b);
}

/* An Int and a Float compare exactly, not the Int rounded to a double:
 * -1, 0 or 1 as a < b, a == b, a > b. */
static int ol_cmp_if(int64_t a, double b) {
    if (b >= 9223372036854775808.0) return -1;
    if (b < -9223372036854775808.0) return 1;
    double t = trunc(b);
    int64_t bi = (int64_t)t;
    if (a < bi) return -1;
    if (a > bi) return 1;
    double frac = b - t;
    if (frac > 0.0) return -1;
    if (frac < 0.0) return 1;
    return 0;
}

OL_COLD static void ol_fail_sqrt(void) { ol_fail("sqrt: cannot take square root of negative number"); }
OL_INLINE double ol_sqrt(double x, uint64_t ln) {
    if (OL_UNLIKELY(x < 0.0)) { OL_AT(ln); ol_fail_sqrt(); }
    return sqrt(x);
}

/* The `math` module's functions beyond the few above, as olang's module
 * computes them (the same libm), with its errors. */
OL_COLD static void ol_fail_mfin(const char *name, double r) {
    char msg[200];
    snprintf(msg, sizeof msg, "%s: the result is not a finite number (%s)", name,
             r != r ? "not a number: no real answer" : "float overflow");
    ol_fail(msg);
}
/* A Float is never inf or NaN: such a result raises. */
OL_INLINE double ol_mfin(const char *name, double r, uint64_t ln) {
    if (OL_UNLIKELY(!(fabs(r) <= 1.7976931348623157e308))) { OL_AT(ln); ol_fail_mfin(name, r); }
    return r;
}
OL_COLD static void ol_fail_ipow_neg(int64_t b, int64_t e) {
    char msg[200];
    snprintf(msg, sizeof msg,
             "math.pow: an Int to a negative power is not an Int; pass a Float (math.pow(%lld.0, %lld))",
             (long long)b, (long long)e);
    ol_fail(msg);
}
/* math.pow of two Ints: Rust's checked_pow, then 0, 1 and -1 to any power. */
static int64_t ol_ipow(int64_t b, int64_t e, uint64_t ln) {
    if (OL_UNLIKELY(e < 0)) { OL_AT(ln); ol_fail_ipow_neg(b, e); }
    if (e <= 0xffffffffLL) {
        uint32_t x = (uint32_t)e;
        int64_t base = b, acc = 1;
        int ok = 1;
        if (x == 0) return 1;
        for (;;) {
            if (x & 1) {
                if (__builtin_mul_overflow(acc, base, &acc)) { ok = 0; break; }
                if (x == 1) return acc;
            }
            x /= 2;
            if (__builtin_mul_overflow(base, base, &base)) { ok = 0; break; }
        }
        (void)ok;
    }
    if (b == 0) return 0;
    if (b == 1) return 1;
    if (b == -1) return e % 2 == 0 ? 1 : -1;
    OL_AT(ln);
    ol_fail("math.pow: integer overflow");
    return 0;
}
static double ol_mlog(double n, double base, uint64_t ln) {
    if (n <= 0.0) { OL_AT(ln); ol_fail("log: input must be positive"); }
    if (base <= 0.0 || base == 1.0) { OL_AT(ln); ol_fail("log: base must be positive and not equal to 1"); }
    return ol_mfin("math.log", log(n) / log(base), ln);
}
static uint64_t ol_ugcd(uint64_t a, uint64_t b) {
    while (b != 0) { uint64_t t = a % b; a = b; b = t; }
    return a;
}
static uint64_t ol_uabs(int64_t a) { return a < 0 ? (uint64_t)0 - (uint64_t)a : (uint64_t)a; }
static int64_t ol_gcd(int64_t a, int64_t b, uint64_t ln) {
    uint64_t g = ol_ugcd(ol_uabs(a), ol_uabs(b));
    if (OL_UNLIKELY(g > (uint64_t)INT64_MAX)) { OL_AT(ln); ol_fail("gcd: result overflows integer range"); }
    return (int64_t)g;
}
static int64_t ol_lcm(int64_t a, int64_t b, uint64_t ln) {
    if (a == 0 || b == 0) return 0;
    uint64_t ua = ol_uabs(a), ub = ol_uabs(b), r;
    if (OL_UNLIKELY(__builtin_mul_overflow(ua / ol_ugcd(ua, ub), ub, &r) || r > (uint64_t)INT64_MAX)) {
        OL_AT(ln);
        ol_fail("lcm: result overflows integer range");
    }
    return (int64_t)r;
}
static int64_t ol_factorial(int64_t n, uint64_t ln) {
    if (n < 0) { OL_AT(ln); ol_fail("factorial: argument must be non-negative"); }
    if (n > 20) { OL_AT(ln); ol_fail("factorial: argument too large (maximum 20)"); }
    int64_t r = 1;
    for (int64_t i = 1; i <= n; i++) r *= i;
    return r;
}
/* olang's math::INT_OPS, by their place there. */
static const char *const ol_int_op_names[] = {
    "wrapping_add", "wrapping_sub", "wrapping_mul", "wrapping_shl", "ushr", "rotl", "rotr",
    "popcount", "clz", "ctz",
};
OL_COLD static void ol_fail_int_op(int id, int64_t count) {
    char msg[160];
    snprintf(msg, sizeof msg, "math.%s: the count must be between 0 and 63, got %lld",
             ol_int_op_names[id], (long long)count);
    ol_fail(msg);
}
OL_INLINE int64_t ol_int_op(int id, int64_t a, int64_t b, uint64_t ln) {
    uint64_t u = (uint64_t)a;
    if (id >= 3 && id <= 6 && OL_UNLIKELY(b < 0 || b > 63)) { OL_AT(ln); ol_fail_int_op(id, b); }
    switch (id) {
    case 0: return (int64_t)(u + (uint64_t)b);
    case 1: return (int64_t)(u - (uint64_t)b);
    case 2: return (int64_t)(u * (uint64_t)b);
    case 3: return (int64_t)(u << b);
    case 4: return (int64_t)(u >> b);
    case 5: return b ? (int64_t)((u << b) | (u >> (64 - b))) : a;
    case 6: return b ? (int64_t)((u >> b) | (u << (64 - b))) : a;
    case 7: return (int64_t)__builtin_popcountll(u);
    case 8: return u ? (int64_t)__builtin_clzll(u) : 64;
    default: return u ? (int64_t)__builtin_ctzll(u) : 64;
    }
}

OL_COLD static void ol_fail_whole(const char *name, double f);
/* math.round / floor / ceil / trunc: the Int a Float rounds to. */
OL_INLINE int64_t ol_whole(const char *name, double f, double r, uint64_t ln) {
    if (OL_UNLIKELY(!(r >= -9223372036854775808.0 && r < 9223372036854775808.0))) {
        OL_AT(ln);
        ol_fail_whole(name, f);
    }
    return (int64_t)r;
}
OL_COLD static void ol_fail_to_int(double f);
OL_INLINE int64_t ol_to_int_f(double x, uint64_t ln) {
    double t = trunc(x);
    if (OL_UNLIKELY(!(t >= -9223372036854775808.0 && t < 9223372036854775808.0))) {
        OL_AT(ln);
        ol_fail_to_int(x);
    }
    return (int64_t)t;
}
OL_INLINE int64_t ol_iabs(int64_t a, uint64_t ln) {
    if (OL_UNLIKELY(a == INT64_MIN)) { OL_AT(ln); ol_fail("abs: integer overflow"); }
    return a < 0 ? -a : a;
}

/* ---- heap objects: reference counted, single threaded --------------------
 *
 * A String or a List is a header with a count. Literals are immortal
 * (rc < 0) and never freed. Every variable owns one reference; a value
 * read out of a variable is borrowed until it is stored somewhere.
 */

enum { OL_TAG_STR = 1, OL_TAG_LIST = 2, OL_TAG_MAP = 3, OL_TAG_REC = 4 };

typedef struct ol_obj {
    int64_t rc;
    int64_t tag;
} ol_obj;

typedef struct ol_str {
    ol_obj h;
    int64_t len;
    const char *data;
    /* The bytes the block holds after the header (and before the final
     * NUL) when the text is stored there; 0 for a literal. */
    int64_t cap;
} ol_str;

typedef union ol_slot {
    int64_t i;
    double f;
    void *p;
} ol_slot;

typedef struct ol_list {
    ol_obj h;
    int64_t len;
    int64_t cap;
    /* 1 when the elements are heap objects this list owns a count on. */
    int64_t heap;
    ol_slot *data;
} ol_list;

/* A map: string keys in the order they were first set (olang's maps are
 * ordered), the values in a parallel array, and an open-addressed index
 * of entry numbers for lookup. Removal closes the gap, as olang's does. */
typedef struct ol_map {
    ol_obj h;
    int64_t len;
    int64_t cap;
    /* 1 when the values are heap objects this map owns a count on. */
    int64_t heap;
    struct ol_str **keys;
    uint64_t *hashes;
    ol_slot *vals;
    int32_t *index;
    int64_t mask;
    /* The last String key looked up by `ol_map_find_s`, its hash and the
     * entry it found (-1: none), so `m[k]` read, tested and then set
     * hashes and probes for `k` once. The map holds a count on that key,
     * so while it is here no other string can have its address, and a
     * string with more than one owner is never changed in place. */
    const struct ol_str *last_k;
    uint64_t last_h;
    int64_t last_e;
} ol_map;

/* A record (`{ x: 1, y: 2 }`): its shape is static, so a field is a slot
 * at a fixed position; `heap` has a bit set for each field holding a
 * counted object. `shape` numbers its field names, so code holding a
 * record of one of several shapes finds a field's slot through it. */
typedef struct ol_rec {
    ol_obj h;
    int32_t n;
    int32_t shape;
    uint64_t heap;
    ol_slot f[];
} ol_rec;

/* A value that may be `()` (a map read), when the value is not a heap
 * object (those use NULL for `()`). */
typedef struct ol_opt {
    int64_t has;
    ol_slot v;
} ol_opt;

static void ol_free(ol_obj *o);

/* Records of up to OL_REC_POOL fields are kept for reuse when freed: a
 * loop that replaces a record with an updated copy (`ps[i] = step(ps[i])`)
 * then allocates nothing in its steady state. Single threaded, as the
 * whole runtime is. */
#define OL_REC_POOL 16
static void *ol_rec_free[OL_REC_POOL + 1];

OL_INLINE void *ol_retain(void *p) {
    ol_obj *o = (ol_obj *)p;
    if (o && o->rc > 0) o->rc++;
    return p;
}
OL_INLINE void ol_release(void *p) {
    ol_obj *o = (ol_obj *)p;
    if (o && o->rc > 0 && --o->rc == 0) ol_free(o);
}

#ifdef OL_ISLAND
/* Inside a boxed program an error longjmps out of the island, past the
 * code that would drop what its frames own. So while an entry runs, every
 * object made is kept in a set (and leaves it when freed); after an error
 * what is still in the set is what the frames held, and is freed
 * (`ol_tr_sweep`). The island's entry holds its lock, so one thread at a
 * time. Nothing made in a call outlives it but the result, and island
 * functions cannot assign the island's globals. */
static void **ol_tr;
static int64_t ol_tr_cap, ol_tr_used;
static int ol_tr_on;
#define OL_TR_DEAD ((void *)1)
static uint64_t ol_tr_hash(const void *p) {
    uint64_t x = (uint64_t)(uintptr_t)p;
    x ^= x >> 33;
    x *= UINT64_C(0xff51afd7ed558ccd);
    x ^= x >> 33;
    return x;
}
static void ol_tr_put(void *p);
static void ol_tr_grow(void) {
    void **old = ol_tr;
    int64_t n = ol_tr_cap;
    ol_tr_cap = n ? n * 2 : 256;
    ol_tr = (void **)calloc((size_t)ol_tr_cap, sizeof(void *));
    if (!ol_tr) {
        fputs("Error: out of memory\n", stderr);
        exit(1);
    }
    ol_tr_used = 0;
    for (int64_t i = 0; i < n; i++)
        if (old[i] && old[i] != OL_TR_DEAD) ol_tr_put(old[i]);
    free(old);
}
static void ol_tr_put(void *p) {
    if ((ol_tr_used + 1) * 2 > ol_tr_cap) ol_tr_grow();
    uint64_t m = (uint64_t)ol_tr_cap - 1;
    for (uint64_t i = ol_tr_hash(p) & m;; i = (i + 1) & m) {
        if (!ol_tr[i]) {
            ol_tr[i] = p;
            ol_tr_used++;
            return;
        }
    }
}
static int64_t ol_tr_find(const void *p) {
    if (!ol_tr_cap) return -1;
    uint64_t m = (uint64_t)ol_tr_cap - 1;
    for (uint64_t i = ol_tr_hash(p) & m;; i = (i + 1) & m) {
        if (!ol_tr[i]) return -1;
        if (ol_tr[i] == p) return (int64_t)i;
    }
}
static void ol_track(void *p) {
    if (ol_tr_on) ol_tr_put(p);
}
static void ol_untrack(void *p) {
    if (!ol_tr_on) return;
    int64_t i = ol_tr_find(p);
    if (i >= 0) ol_tr[i] = OL_TR_DEAD;
}
/* The call ended: what it made is the caller's now. */
static void ol_tr_end(void) {
    ol_tr_on = 0;
    if (ol_tr_used) memset(ol_tr, 0, sizeof(void *) * (size_t)ol_tr_cap);
    ol_tr_used = 0;
}
static void ol_tr_sweep(void);
#else
#define ol_track(p) ((void)0)
#define ol_untrack(p) ((void)0)
#endif

static void *ol_alloc(size_t n) {
    void *p = malloc(n ? n : 1);
    if (!p) {
        fputs("Error: out of memory\n", stderr);
        exit(1);
    }
    return p;
}

static void ol_free(ol_obj *o) {
    ol_untrack(o);
    if (o->tag == OL_TAG_LIST) {
        ol_list *l = (ol_list *)o;
        if (l->heap)
            for (int64_t i = 0; i < l->len; i++) ol_release(l->data[i].p);
        free(l->data);
    } else if (o->tag == OL_TAG_MAP) {
        ol_map *m = (ol_map *)o;
        for (int64_t i = 0; i < m->len; i++) {
            ol_release(m->keys[i]);
            if (m->heap) ol_release(m->vals[i].p);
        }
        ol_release((void *)m->last_k);
        free(m->keys);
        free(m->hashes);
        free(m->vals);
        free(m->index);
    } else if (o->tag == OL_TAG_REC) {
        ol_rec *r = (ol_rec *)o;
        for (int64_t i = 0; i < r->n; i++)
            if (r->heap >> i & 1) ol_release(r->f[i].p);
        if (r->n <= OL_REC_POOL) {
            *(void **)r = ol_rec_free[r->n];
            ol_rec_free[r->n] = r;
            return;
        }
    }
    free(o);
}

/* ---- strings ------------------------------------------------------------- */

#define OL_STR_LIT(name, text, n) static ol_str name = {{-1, OL_TAG_STR}, (n), (text)}

static ol_str *ol_str_new(const char *bytes, int64_t len) {
    ol_str *s = (ol_str *)ol_alloc(sizeof(ol_str) + (size_t)len + 1);
    char *d = (char *)(s + 1);
    memcpy(d, bytes, (size_t)len);
    d[len] = 0;
    s->h.rc = 1;
    s->h.tag = OL_TAG_STR;
    ol_track(s);
    s->len = len;
    s->data = d;
    s->cap = len;
    return s;
}

static ol_str *ol_str_concat(const ol_str *a, const ol_str *b) {
    ol_str *s = (ol_str *)ol_alloc(sizeof(ol_str) + (size_t)(a->len + b->len) + 1);
    char *d = (char *)(s + 1);
    memcpy(d, a->data, (size_t)a->len);
    memcpy(d + a->len, b->data, (size_t)b->len);
    d[a->len + b->len] = 0;
    s->h.rc = 1;
    s->h.tag = OL_TAG_STR;
    ol_track(s);
    s->len = a->len + b->len;
    s->data = d;
    s->cap = s->len;
    return s;
}

/* `a + b`, the caller handing over its count on `a`: `a` grown in place
 * (doubling its room) when nothing else holds it, else a new string. */
static ol_str *ol_str_append(ol_str *a, const ol_str *b) {
    if (a->h.rc != 1 || a == b || a->data != (const char *)(a + 1)) {
        ol_str *s = ol_str_concat(a, b);
        ol_release(a);
        return s;
    }
    int64_t n = a->len + b->len;
    if (n > a->cap) {
        int64_t cap = a->cap * 2 > n ? a->cap * 2 : n;
        if (cap < 32) cap = 32;
        ol_untrack(a);
        ol_str *g = (ol_str *)realloc(a, sizeof(ol_str) + (size_t)cap + 1);
        if (!g) {
            fputs("Error: out of memory\n", stderr);
            exit(1);
        }
        a = g;
        ol_track(a);
        a->data = (const char *)(a + 1);
        a->cap = cap;
    }
    char *d = (char *)(a + 1);
    memcpy(d + a->len, b->data, (size_t)b->len);
    d[n] = 0;
    a->len = n;
    return a;
}

static bool ol_str_eq(const ol_str *a, const ol_str *b) {
    return a->len == b->len && memcmp(a->data, b->data, (size_t)a->len) == 0;
}

/* UTF-8 byte order is Unicode scalar order, so bytes compare as olang does. */
static int ol_str_cmp(const ol_str *a, const ol_str *b) {
    int64_t n = a->len < b->len ? a->len : b->len;
    int c = memcmp(a->data, b->data, (size_t)n);
    if (c) return c < 0 ? -1 : 1;
    return a->len < b->len ? -1 : (a->len > b->len ? 1 : 0);
}

/* The length olang reports: Unicode scalars, not bytes. */
static int64_t ol_str_len(const ol_str *s) {
    int64_t n = 0;
    for (int64_t i = 0; i < s->len; i++)
        if (((unsigned char)s->data[i] & 0xC0) != 0x80) n++;
    return n;
}

/* A growable byte buffer: templates and to_string write into one. */
typedef struct ol_buf {
    char *data;
    int64_t len, cap;
} ol_buf;

static void ol_buf_put(ol_buf *b, const char *s, int64_t n) {
    if (n <= 0) return;
    if (b->len + n > b->cap) {
        int64_t cap = b->cap ? b->cap * 2 : 64;
        while (cap < b->len + n) cap *= 2;
        char *d = (char *)realloc(b->data, (size_t)cap);
        if (!d) {
            fputs("Error: out of memory\n", stderr);
            exit(1);
        }
        b->data = d;
        b->cap = cap;
    }
    memcpy(b->data + b->len, s, (size_t)n);
    b->len += n;
}

static ol_str *ol_buf_finish(ol_buf *b) {
    ol_str *s = ol_str_new(b->data ? b->data : "", b->len);
    free(b->data);
    return s;
}

/* An Int's decimal text into `out` (at least 20 bytes); its length. */
static int64_t ol_fmt_int(char *out, int64_t v) {
    char tmp[24];
    int n = 0;
    uint64_t u = v < 0 ? (uint64_t)0 - (uint64_t)v : (uint64_t)v;
    do {
        tmp[n++] = (char)('0' + u % 10);
        u /= 10;
    } while (u);
    int64_t len = 0;
    if (v < 0) out[len++] = '-';
    while (n) out[len++] = tmp[--n];
    return len;
}

static void ol_buf_int(ol_buf *b, int64_t v) {
    char tmp[24];
    ol_buf_put(b, tmp, ol_fmt_int(tmp, v));
}

/* `text`, a number from printf's `%.*e` with `prec` decimals, with its last
 * digit one higher. */
static void ol_next_digit_up(char *text, size_t size, int prec) {
    char *e = strchr(text, 'e');
    for (char *p = e - 1; p >= text; p--) {
        if (*p == '.') continue;
        if (*p < '9') { (*p)++; return; }
        *p = '0';
    }
    /* 9.99 and up: 1.00 with the next exponent */
    int exponent = atoi(e + 1) + 1;
    snprintf(text, size, "%.*fe%d", prec, 1.0, exponent);
}

/* A Float as olang prints it (ast::format_float): the shortest digits
 * that read back to the same double; plain form for a magnitude in
 * [1e-4, 1e16) and for zero, exponent form (`1e20`, `1.5e-5`) otherwise;
 * a whole number in plain form keeps its `.0`. */
static void ol_buf_float(ol_buf *b, double x) {
    if (isnan(x)) { ol_buf_put(b, "NaN", 3); return; }
    if (isinf(x)) {
        if (x < 0) ol_buf_put(b, "-inf", 4); else ol_buf_put(b, "inf", 3);
        return;
    }
    if (signbit(x)) ol_buf_put(b, "-", 1);
    double a = fabs(x);
    if (a == 0.0) { ol_buf_put(b, "0.0", 3); return; }
    /* Shortest round-trip digits. */
    char tmp[40];
    int prec, exp2;
    bool power_of_two = frexp(a, &exp2) == 0.5;
    for (prec = 0; prec < 17; prec++) {
        snprintf(tmp, sizeof tmp, "%.*e", prec, a);
        if (strtod(tmp, NULL) == a) break;
        /* Below a power of two the doubles lie twice as close as above
           it: the nearest text can miss on the near side while the next
           one up, farther off, still reads back. That one is shortest. */
        if (power_of_two) {
            ol_next_digit_up(tmp, sizeof tmp, prec);
            if (strtod(tmp, NULL) == a) break;
        }
    }
    if (prec == 17) snprintf(tmp, sizeof tmp, "%.*e", 16, a);
    /* tmp is d[.ddd]e[+-]XX */
    char digits[24];
    int nd = 0;
    char *p = tmp;
    for (; *p && *p != 'e'; p++)
        if (*p != '.') digits[nd++] = *p;
    /* printf rounds an exact tie to even; olang (Rust's shortest form)
       rounds it up: -999593793141973.25 prints ...973.3. A tie shows as
       a 5 and then only zeros in the exact expansion. An even digit that
       is also the exact expansion's was kept, and goes up here (no carry:
       it is <= 8); one that is not was odd and has gone up already
       (1117068713422801.75 is ...801.8 from printf too). */
    if (prec < 17 && (digits[nd - 1] - '0') % 2 == 0) {
        char ex[800];
        snprintf(ex, sizeof ex, "%.*e", prec + 761, a);
        char *q = ex + prec + 2; /* the first digit dropped */
        char kept = prec ? q[-1] : ex[0];
        if (*q == '5' && kept == digits[nd - 1]) {
            for (q++; *q == '0'; q++) {}
            if (*q == 'e') digits[nd - 1]++;
        }
    }
    while (nd > 1 && digits[nd - 1] == '0') nd--;
    int exp10 = atoi(p + 1);
    if (!(a >= 1e-4 && a < 1e16)) {
        ol_buf_put(b, digits, 1);
        if (nd > 1) {
            ol_buf_put(b, ".", 1);
            ol_buf_put(b, digits + 1, nd - 1);
        }
        char e[16];
        int n = snprintf(e, sizeof e, "e%d", exp10);
        ol_buf_put(b, e, n);
        return;
    }
    if (exp10 >= 0) {
        int whole = exp10 + 1;
        if (nd <= whole) {
            ol_buf_put(b, digits, nd);
            for (int i = nd; i < whole; i++) ol_buf_put(b, "0", 1);
            ol_buf_put(b, ".0", 2);
        } else {
            ol_buf_put(b, digits, whole);
            ol_buf_put(b, ".", 1);
            ol_buf_put(b, digits + whole, nd - whole);
        }
    } else {
        ol_buf_put(b, "0.", 2);
        for (int i = 0; i < -exp10 - 1; i++) ol_buf_put(b, "0", 1);
        ol_buf_put(b, digits, nd);
    }
}

static void ol_buf_bool(ol_buf *b, bool v) {
    if (v) ol_buf_put(b, "true", 4); else ol_buf_put(b, "false", 5);
}

static void ol_buf_str(ol_buf *b, const ol_str *s) { ol_buf_put(b, s->data, s->len); }

OL_COLD static void ol_fail_whole(const char *name, double f) {
    ol_buf b = {0};
    ol_buf_put(&b, "math.", 5);
    ol_buf_put(&b, name, (int64_t)strlen(name));
    ol_buf_put(&b, ": ", 2);
    ol_buf_float(&b, f);
    ol_buf_put(&b, " is outside the Int range", 25);
    ol_buf_put(&b, "", 1);
    ol_fail(b.data);
}

OL_COLD static void ol_fail_to_int(double f) {
    ol_buf b = {0};
    ol_buf_put(&b, "to_int: ", 8);
    ol_buf_float(&b, f);
    ol_buf_put(&b, " is outside the Int range" OL_BIGINT, 25 + (int64_t)strlen(OL_BIGINT));
    ol_buf_put(&b, "", 1);
    ol_fail(b.data);
}

static ol_str *ol_str_of_int(int64_t v) {
    char tmp[24];
    return ol_str_new(tmp, ol_fmt_int(tmp, v));
}
static ol_str *ol_str_of_float(double v) { ol_buf b = {0}; ol_buf_float(&b, v); return ol_buf_finish(&b); }
static ol_str *ol_str_of_bool(bool v) { ol_buf b = {0}; ol_buf_bool(&b, v); return ol_buf_finish(&b); }

/* ---- the program's stack ---------------------------------------------- */

#ifndef OL_ISLAND
/* olang stops a recursion at 100,000 calls, and the stack a process starts
 * with (8 MB as a rule) holds that many only when every C frame is small.
 * The program runs on one of its own: 1 GB of addresses, about 10 KB a
 * call, whose pages cost nothing until they are used. */
#define OL_STACK_BYTES ((size_t)1 << 30)
#if defined(__SANITIZE_ADDRESS__)
#define OL_STACK_THREAD 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer)
#define OL_STACK_THREAD 1
#endif
#endif
#if defined(__linux__) && defined(__GLIBC__) && !defined(OL_STACK_THREAD)
/* The same thread on another stack: with a second thread glibc's malloc
 * and stdio would take locks on every call. */
#include <sys/mman.h>
#include <ucontext.h>
static ucontext_t ol_start_context, ol_program_context;
static int (*ol_program_body)(void);
static int ol_program_status;
static void ol_program_entry(void) { ol_program_status = ol_program_body(); }
static int ol_on_own_stack(int (*body)(void)) {
    void *stack = MAP_FAILED;
    size_t size = OL_STACK_BYTES;
    /* less when the process may not have that many addresses */
    for (; size >= (size_t)16 << 20; size /= 2) {
        stack = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_STACK, -1, 0);
        if (stack != MAP_FAILED) break;
    }
    if (stack == MAP_FAILED || getcontext(&ol_program_context) != 0) return body();
    mprotect(stack, 65536, PROT_NONE);
    madvise(stack, size, MADV_NOHUGEPAGE);
    ol_program_body = body;
    ol_program_context.uc_stack.ss_sp = stack;
    ol_program_context.uc_stack.ss_size = size;
    ol_program_context.uc_link = &ol_start_context;
    makecontext(&ol_program_context, ol_program_entry, 0);
    if (swapcontext(&ol_start_context, &ol_program_context) != 0) return body();
    return ol_program_status;
}
#else
#include <pthread.h>
static int ol_program_status;
static void *ol_program_entry(void *body) {
    ol_program_status = (*(int (**)(void))body)();
    return NULL;
}
static int ol_on_own_stack(int (*body)(void)) {
    pthread_attr_t attr;
    pthread_t thread;
    if (pthread_attr_init(&attr) != 0) return body();
    for (size_t size = OL_STACK_BYTES; size >= (size_t)16 << 20; size /= 2) {
        if (pthread_attr_setstacksize(&attr, size) != 0) continue;
        if (pthread_create(&thread, &attr, ol_program_entry, &body) != 0) continue;
        pthread_join(thread, NULL);
        return ol_program_status;
    }
    return body();
}
#endif
#endif

/* ---- printing -------------------------------------------------------------- */

static void ol_out(ol_buf *b, bool newline) {
    if (newline) ol_buf_put(b, "\n", 1);
    if (b->len) fwrite(b->data, 1, (size_t)b->len, stdout);
    free(b->data);
}

/* ---- lists ------------------------------------------------------------------- */

static ol_list *ol_list_new(int64_t cap, int64_t heap) {
    ol_list *l = (ol_list *)ol_alloc(sizeof(ol_list));
    l->h.rc = 1;
    l->h.tag = OL_TAG_LIST;
    ol_track(l);
    l->len = 0;
    l->cap = cap;
    l->heap = heap;
    l->data = (ol_slot *)ol_alloc(sizeof(ol_slot) * (size_t)(cap ? cap : 1));
    return l;
}

static void ol_list_grow(ol_list *l, int64_t need) {
    int64_t cap = l->cap ? l->cap * 2 : 4;
    while (cap < need) cap *= 2;
    ol_slot *d = (ol_slot *)realloc(l->data, sizeof(ol_slot) * (size_t)cap);
    if (!d) {
        fputs("Error: out of memory\n", stderr);
        exit(1);
    }
    l->data = d;
    l->cap = cap;
}

/* Append, taking the element's count when the list owns heap elements. */
OL_INLINE void ol_list_push(ol_list *l, ol_slot v) {
    if (OL_UNLIKELY(l->len == l->cap)) ol_list_grow(l, l->len + 1);
    l->data[l->len++] = v;
}

/* A private copy of a shared list: the copy-on-write half of value
 * semantics. Consumes the caller's reference to `l`. */
static ol_list *ol_list_unshare(ol_list *l) {
    ol_list *c = ol_list_new(l->len, l->heap);
    memcpy(c->data, l->data, sizeof(ol_slot) * (size_t)l->len);
    c->len = l->len;
    if (l->heap)
        for (int64_t i = 0; i < c->len; i++) ol_retain(c->data[i].p);
    ol_release(l);
    return c;
}

OL_INLINE ol_list *ol_list_own(ol_list *l) {
    if (OL_UNLIKELY(l->h.rc != 1)) return ol_list_unshare(l);
    return l;
}

OL_COLD static void ol_fail_index(int64_t i, int64_t len) {
    ol_fail_fmt2("Index %lld out of bounds for list of length %lld", i, len);
}
OL_COLD static void ol_fail_col_index(int64_t i, int64_t len) {
    ol_fail_fmt2("col.set: index %lld out of bounds for list of length %lld", i, len);
}

OL_INLINE ol_slot ol_list_get(const ol_list *l, int64_t i, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)l->len)) { OL_AT(ln); ol_fail_index(i, l->len); }
    return l->data[i];
}

/* The same read through a list's buffer and length held in locals: a
 * loop that only reads a list, or writes the list it owns alone, keeps
 * them in registers instead of reloading them after every store. */
OL_INLINE ol_slot ol_slot_get(const ol_slot *d, int64_t n, int64_t i, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)n)) { OL_AT(ln); ol_fail_index(i, n); }
    return d[i];
}
OL_INLINE void ol_slot_put(ol_slot *d, int64_t n, int64_t i, ol_slot v, bool subscript, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)n)) {
        OL_AT(ln);
        if (subscript) ol_fail_index(i, n); else ol_fail_col_index(i, n);
    }
    d[i] = v;
}

/* For loops whose Float checks wait until a stretch of iterations ends
 * (cgen/regions.rs). The list slots such a stretch may have to put back:
 * one buffer does, since a stretch calls nothing and never nests. */
static ol_slot ol_kept[512];
/* Whether every Float of a list is finite. */
static inline bool ol_slots_finite(const ol_slot *d, int64_t n) {
    bool finite = true;
    for (int64_t i = 0; i < n; i++) finite &= isfinite(d[i].f) != 0;
    return finite;
}
/* The turns of a loop from `s` to `en` (s <= en), as far as 2^40. */
OL_INLINE int64_t ol_turns(int64_t s, int64_t en) {
    uint64_t n = (uint64_t)en - (uint64_t)s;
    return n > ((uint64_t)1 << 40) ? (int64_t)1 << 40 : (int64_t)n + 1;
}

/* The length of the shortest of the `n` rows of a list of lists: below
 * it, `rows[k][j]` cannot fail for any row k. Walked once and kept in *m
 * (-1 until then), a local declared where a loop holds the list, which
 * cannot change while held. A loop of `trips` iterations, few beside the
 * rows there are, gets 0 (nothing proved) instead of paying for the walk. */
static inline int64_t ol_rows_min(const ol_slot *d, int64_t n, int64_t trips, int64_t *m) {
    if (*m >= 0) return *m;
    if (trips < n / 4) return 0;
    int64_t shortest = INT64_MAX;
    for (int64_t k = 0; k < n; k++) {
        int64_t len = ((const ol_list *)d[k].p)->len;
        if (len < shortest) shortest = len;
    }
    return *m = shortest;
}

/* Store into a list this code owns alone (rc 1): the old element's count
 * is dropped, the new one's taken over. */
OL_INLINE void ol_list_put(ol_list *l, int64_t i, ol_slot v, bool subscript, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)l->len)) {
        OL_AT(ln);
        if (subscript) ol_fail_index(i, l->len); else ol_fail_col_index(i, l->len);
    }
    if (l->heap) ol_release(l->data[i].p);
    l->data[i] = v;
}

static ol_list *ol_list_concat(const ol_list *a, const ol_list *b, int64_t heap) {
    ol_list *c = ol_list_new(a->len + b->len, heap);
    memcpy(c->data, a->data, sizeof(ol_slot) * (size_t)a->len);
    memcpy(c->data + a->len, b->data, sizeof(ol_slot) * (size_t)b->len);
    c->len = a->len + b->len;
    if (heap)
        for (int64_t i = 0; i < c->len; i++) ol_retain(c->data[i].p);
    return c;
}

/* `xs = xs + ys`, in place when `xs` is owned alone. Consumes `a`. */
static ol_list *ol_list_extend(ol_list *a, const ol_list *b, int64_t heap) {
    if (a->h.rc != 1) {
        ol_list *c = ol_list_concat(a, b, heap);
        ol_release(a);
        return c;
    }
    if (a->len + b->len > a->cap) ol_list_grow(a, a->len + b->len);
    memcpy(a->data + a->len, b->data, sizeof(ol_slot) * (size_t)b->len);
    if (heap)
        for (int64_t i = 0; i < b->len; i++) ol_retain(b->data[i].p);
    a->len += b->len;
    a->heap = heap;
    return a;
}

/* Lists of Ints the compiler proved are each 0 or 1 (`Ty::Bit`
 * elements) keep a byte per element: the same header, `data` pointing at
 * bytes and `cap` counting them, `heap` 0. Only these functions and the
 * byte reads and writes below touch their elements. */
static ol_list *ol_blist_new(int64_t cap) {
    ol_list *l = (ol_list *)ol_alloc(sizeof(ol_list));
    l->h.rc = 1;
    l->h.tag = OL_TAG_LIST;
    ol_track(l);
    l->len = 0;
    l->cap = cap;
    l->heap = 0;
    l->data = (ol_slot *)ol_alloc((size_t)(cap ? cap : 1));
    return l;
}

static void ol_blist_grow(ol_list *l, int64_t need) {
    int64_t cap = l->cap ? l->cap * 2 : 16;
    while (cap < need) cap *= 2;
    ol_slot *d = (ol_slot *)realloc(l->data, (size_t)cap);
    if (!d) {
        fputs("Error: out of memory\n", stderr);
        exit(1);
    }
    l->data = d;
    l->cap = cap;
}

OL_INLINE void ol_blist_push(ol_list *l, int64_t v) {
    if (OL_UNLIKELY(l->len == l->cap)) ol_blist_grow(l, l->len + 1);
    ((uint8_t *)l->data)[l->len++] = (uint8_t)v;
}

/* Consumes the caller's reference to `l`. */
static ol_list *ol_blist_unshare(ol_list *l) {
    ol_list *c = ol_blist_new(l->len);
    memcpy(c->data, l->data, (size_t)l->len);
    c->len = l->len;
    ol_release(l);
    return c;
}

OL_INLINE ol_list *ol_blist_own(ol_list *l) {
    if (OL_UNLIKELY(l->h.rc != 1)) return ol_blist_unshare(l);
    return l;
}

OL_INLINE int64_t ol_blist_get(const ol_list *l, int64_t i, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)l->len)) { OL_AT(ln); ol_fail_index(i, l->len); }
    return ((const uint8_t *)l->data)[i];
}
OL_INLINE void ol_blist_put(ol_list *l, int64_t i, int64_t v, bool subscript, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)l->len)) {
        OL_AT(ln);
        if (subscript) ol_fail_index(i, l->len); else ol_fail_col_index(i, l->len);
    }
    ((uint8_t *)l->data)[i] = (uint8_t)v;
}
/* Through the buffer and length a loop keeps in locals. */
OL_INLINE int64_t ol_byte_get(const uint8_t *d, int64_t n, int64_t i, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)n)) { OL_AT(ln); ol_fail_index(i, n); }
    return d[i];
}
OL_INLINE void ol_byte_put(uint8_t *d, int64_t n, int64_t i, int64_t v, bool subscript, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)n)) {
        OL_AT(ln);
        if (subscript) ol_fail_index(i, n); else ol_fail_col_index(i, n);
    }
    d[i] = (uint8_t)v;
}

static ol_list *ol_blist_concat(const ol_list *a, const ol_list *b) {
    ol_list *c = ol_blist_new(a->len + b->len);
    memcpy(c->data, a->data, (size_t)a->len);
    memcpy((uint8_t *)c->data + a->len, b->data, (size_t)b->len);
    c->len = a->len + b->len;
    return c;
}

/* `xs = xs + ys`, in place when `xs` is owned alone. Consumes `a`. */
static ol_list *ol_blist_extend(ol_list *a, const ol_list *b) {
    if (a->h.rc != 1) {
        ol_list *c = ol_blist_concat(a, b);
        ol_release(a);
        return c;
    }
    if (a->len + b->len > a->cap) ol_blist_grow(a, a->len + b->len);
    memcpy((uint8_t *)a->data + a->len, b->data, (size_t)b->len);
    a->len += b->len;
    return a;
}

/* `[a, ...rest]`: the items of `l` from `from` on, a new list. */
static ol_list *ol_list_slice(const ol_list *l, int64_t from) {
    int64_t n = l->len > from ? l->len - from : 0;
    ol_list *c = ol_list_new(n, l->heap);
    if (n) memcpy(c->data, l->data + from, sizeof(ol_slot) * (size_t)n);
    c->len = n;
    if (l->heap)
        for (int64_t i = 0; i < n; i++) ol_retain(c->data[i].p);
    return c;
}

OL_COLD static void ol_fail_filled(int64_t n) {
    char buf[96];
    snprintf(buf, sizeof buf, "col.filled: length must be non-negative, got %lld", (long long)n);
    ol_fail(buf);
}

/* ---- time ------------------------------------------------------------------------ */

static int64_t ol_monotonic_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

/* `/` whose result the caller checks finite later (see cgen's `force`):
 * the divisor's zero check stays here, where olang makes it. */
OL_INLINE double ol_fdiv_raw(double a, double b, uint64_t ln) {
    if (OL_UNLIKELY(b == 0.0)) { OL_AT(ln); ol_fail_div0(); }
    return a / b;
}


/* ---- printing values inside containers ----------------------------------------- */

/* A String inside a container prints as olang source writes it: quoted,
 * with `\"`, `\\`, `\n`, `\r`, `\t`, `\0` and the other control
 * characters (`\u{1}`) escaped. */
static void ol_buf_quoted(ol_buf *b, const ol_str *s) {
    ol_buf_put(b, "\"", 1);
    int64_t start = 0;
    for (int64_t i = 0; i < s->len; i++) {
        unsigned char c = (unsigned char)s->data[i];
        const char *esc = NULL;
        char tmp[16];
        switch (c) {
        case '"': esc = "\\\""; break;
        case '\\': esc = "\\\\"; break;
        case '\n': esc = "\\n"; break;
        case '\r': esc = "\\r"; break;
        case '\t': esc = "\\t"; break;
        case 0: esc = "\\0"; break;
        default:
            if (c < 0x20 || c == 0x7f) {
                snprintf(tmp, sizeof tmp, "\\u{%x}", c);
                esc = tmp;
            }
        }
        if (esc) {
            ol_buf_put(b, s->data + start, i - start);
            ol_buf_put(b, esc, (int64_t)strlen(esc));
            start = i + 1;
        }
    }
    ol_buf_put(b, s->data + start, s->len - start);
    ol_buf_put(b, "\"", 1);
}

/* ---- maps ------------------------------------------------------------------------ */

/* An Int (or Bool) key is its text, as olang makes it. */
static int64_t ol_key_int(char *buf, int64_t v) { return ol_fmt_int(buf, v); }

OL_INLINE uint64_t ol_hash(const char *p, int64_t n) {
    uint64_t h = 0x9E3779B97F4A7C15ull ^ (uint64_t)n;
    while (n >= 8) {
        uint64_t w;
        memcpy(&w, p, 8);
        h = (h ^ w) * 0xff51afd7ed558ccdull;
        h ^= h >> 32;
        p += 8;
        n -= 8;
    }
    uint64_t w = 0;
    memcpy(&w, p, (size_t)n);
    h = (h ^ w) * 0xc4ceb9fe1a85ec53ull;
    h ^= h >> 29;
    h *= 0xff51afd7ed558ccdull;
    h ^= h >> 32;
    return h;
}

static ol_map *ol_map_new(int64_t cap, int64_t heap) {
    ol_map *m = (ol_map *)ol_alloc(sizeof(ol_map));
    m->h.rc = 1;
    m->h.tag = OL_TAG_MAP;
    ol_track(m);
    m->len = 0;
    m->cap = cap < 4 ? 4 : cap;
    m->heap = heap;
    m->keys = (ol_str **)ol_alloc(sizeof(ol_str *) * (size_t)m->cap);
    m->hashes = (uint64_t *)ol_alloc(sizeof(uint64_t) * (size_t)m->cap);
    m->vals = (ol_slot *)ol_alloc(sizeof(ol_slot) * (size_t)m->cap);
    int64_t slots = 8;
    while (slots < m->cap * 2) slots *= 2;
    m->index = (int32_t *)ol_alloc(sizeof(int32_t) * (size_t)slots);
    memset(m->index, 0xff, sizeof(int32_t) * (size_t)slots);
    m->mask = slots - 1;
    m->last_k = NULL;
    m->last_h = 0;
    m->last_e = -1;
    return m;
}

/* The last lookup (see `ol_map.last_k`). An island keeps none: an error
 * there frees what the call made, a cached key with it, while a map made
 * before the call would still point at it. */
static void ol_map_remember(ol_map *m, const ol_str *k, uint64_t h, int64_t e) {
#ifndef OL_ISLAND
    ol_retain((void *)k);
    ol_release((void *)m->last_k);
    m->last_k = k;
    m->last_h = h;
    m->last_e = e;
#else
    (void)m, (void)k, (void)h, (void)e;
#endif
}
static void ol_map_forget(ol_map *m) {
    ol_release((void *)m->last_k);
    m->last_k = NULL;
    m->last_e = -1;
}

static void ol_map_reindex(ol_map *m) {
    int64_t slots = 8;
    while (slots < m->cap * 2) slots *= 2;
    if (slots - 1 != m->mask) {
        free(m->index);
        m->index = (int32_t *)ol_alloc(sizeof(int32_t) * (size_t)slots);
        m->mask = slots - 1;
    }
    memset(m->index, 0xff, sizeof(int32_t) * (size_t)slots);
    for (int64_t i = 0; i < m->len; i++) {
        uint64_t j = m->hashes[i] & (uint64_t)m->mask;
        while (m->index[j] >= 0) j = (j + 1) & (uint64_t)m->mask;
        m->index[j] = (int32_t)i;
    }
}

/* The entry number of a key, or -1. */
OL_INLINE int64_t ol_map_find(const ol_map *m, const char *p, int64_t n, uint64_t h) {
    uint64_t j = h & (uint64_t)m->mask;
    for (;;) {
        int32_t e = m->index[j];
        if (e < 0) return -1;
        if (m->hashes[e] == h) {
            const ol_str *k = m->keys[e];
            if (k->len == n && memcmp(k->data, p, (size_t)n) == 0) return e;
        }
        j = (j + 1) & (uint64_t)m->mask;
    }
}
OL_INLINE int64_t ol_map_find_s(const ol_map *m, const ol_str *k) {
    if (m->last_k == k) return m->last_e;
    uint64_t h = ol_hash(k->data, k->len);
    int64_t e = ol_map_find(m, k->data, k->len, h);
    /* The cache is no part of the map's value: a shared map keeps one too. */
    ol_map_remember((ol_map *)m, k, h, e);
    return e;
}
static int64_t ol_map_find_i(const ol_map *m, int64_t k) {
    char buf[24];
    int64_t n = ol_key_int(buf, k);
    return ol_map_find(m, buf, n, ol_hash(buf, n));
}

/* A private copy of a shared map. Consumes the caller's reference. */
static ol_map *ol_map_unshare(ol_map *m) {
    ol_map *c = ol_map_new(m->len, m->heap);
    memcpy(c->keys, m->keys, sizeof(ol_str *) * (size_t)m->len);
    memcpy(c->hashes, m->hashes, sizeof(uint64_t) * (size_t)m->len);
    memcpy(c->vals, m->vals, sizeof(ol_slot) * (size_t)m->len);
    c->len = m->len;
    for (int64_t i = 0; i < c->len; i++) {
        ol_retain(c->keys[i]);
        if (c->heap) ol_retain(c->vals[i].p);
    }
    ol_map_reindex(c);
    ol_release(m);
    return c;
}

OL_INLINE ol_map *ol_map_own(ol_map *m) {
    if (OL_UNLIKELY(m->h.rc != 1)) return ol_map_unshare(m);
    return m;
}

/* Set a key in a map this code owns alone: an existing key keeps its
 * place, a new one goes last. Takes over the key's and the value's
 * counts. */
static void ol_map_insert(ol_map *m, ol_str *k, uint64_t h, ol_slot v);
static void ol_map_put_h(ol_map *m, ol_str *k, uint64_t h, ol_slot v, int64_t heap) {
    if (heap) m->heap = 1;
    int64_t e = ol_map_find(m, k->data, k->len, h);
    if (e >= 0) {
        ol_release(k);
        if (m->heap) ol_release(m->vals[e].p);
        m->vals[e] = v;
        return;
    }
    ol_map_insert(m, k, h, v);
}

/* A key known to be absent goes last. */
static void ol_map_insert(ol_map *m, ol_str *k, uint64_t h, ol_slot v) {
    if (m->len == m->cap) {
        int64_t cap = m->cap * 2;
        ol_str **keys = (ol_str **)realloc(m->keys, sizeof(ol_str *) * (size_t)cap);
        uint64_t *hashes = (uint64_t *)realloc(m->hashes, sizeof(uint64_t) * (size_t)cap);
        ol_slot *vals = (ol_slot *)realloc(m->vals, sizeof(ol_slot) * (size_t)cap);
        if (!keys || !hashes || !vals) {
            fputs("Error: out of memory\n", stderr);
            exit(1);
        }
        m->keys = keys;
        m->hashes = hashes;
        m->vals = vals;
        m->cap = cap;
        ol_map_reindex(m);
    }
    int64_t e = m->len++;
    m->keys[e] = k;
    m->hashes[e] = h;
    m->vals[e] = v;
    uint64_t j = h & (uint64_t)m->mask;
    while (m->index[j] >= 0) j = (j + 1) & (uint64_t)m->mask;
    m->index[j] = (int32_t)e;
    /* A cached miss may be this key; a cached hit keeps its entry. */
    if (m->last_k == k) m->last_e = e;
    else if (m->last_e < 0) ol_map_forget(m);
}

static void ol_map_put_s(ol_map *m, ol_str *k, ol_slot v, int64_t heap) {
    if (m->last_k == k) {
        /* Looked up just before (`m[k]` read or tested, then set). */
        if (heap) m->heap = 1;
        int64_t e = m->last_e;
        if (e >= 0) {
            ol_release(k);
            if (m->heap) ol_release(m->vals[e].p);
            m->vals[e] = v;
        } else {
            ol_map_insert(m, k, m->last_h, v);
        }
        return;
    }
    ol_map_put_h(m, k, ol_hash(k->data, k->len), v, heap);
}
static void ol_map_put_i(ol_map *m, int64_t k, ol_slot v, int64_t heap) {
    char buf[24];
    int64_t n = ol_key_int(buf, k);
    uint64_t h = ol_hash(buf, n);
    int64_t e = ol_map_find(m, buf, n, h);
    if (e >= 0) {
        if (heap) m->heap = 1;
        if (m->heap) ol_release(m->vals[e].p);
        m->vals[e] = v;
        return;
    }
    ol_map_put_h(m, ol_str_new(buf, n), h, v, heap);
}

/* `col.unique` of Ints (kind 0), Bools (1) or Strings (2): each value's
 * first time, in order. */
static ol_list *ol_list_unique(const ol_list *l, int kind) {
    ol_list *c = ol_list_new(l->len, kind == 2);
    if (kind == 1) {
        int seen[2] = {0, 0};
        for (int64_t i = 0; i < l->len; i++) {
            int b = l->data[i].i ? 1 : 0;
            if (!seen[b]) { seen[b] = 1; c->data[c->len++] = l->data[i]; }
        }
        return c;
    }
    ol_map *m = ol_map_new(l->len, 0);
    for (int64_t i = 0; i < l->len; i++) {
        ol_slot v = l->data[i];
        if (kind == 2) {
            if (ol_map_find_s(m, (const ol_str *)v.p) >= 0) continue;
            ol_map_put_s(m, (ol_str *)ol_retain(v.p), (ol_slot){.i = 0}, 0);
            ol_retain(v.p);
        } else {
            if (ol_map_find_i(m, v.i) >= 0) continue;
            ol_map_put_i(m, v.i, (ol_slot){.i = 0}, 0);
        }
        c->data[c->len++] = v;
    }
    ol_release(m);
    return c;
}

/* Every entry of `src` set in `m` (owned alone), in `src`'s order. */
static void ol_map_merge(ol_map *m, const ol_map *src) {
    for (int64_t i = 0; i < src->len; i++) {
        if (src->heap) ol_retain(src->vals[i].p);
        ol_map_put_h(m, (ol_str *)ol_retain(src->keys[i]), src->hashes[i], src->vals[i], src->heap);
    }
}

/* `map_remove`: the map without the entry, the gap closed. Consumes `m`. */
static ol_map *ol_map_without_e(ol_map *m, int64_t e) {
    if (e < 0) return m;
    m = ol_map_own(m);
    ol_release(m->keys[e]);
    if (m->heap) ol_release(m->vals[e].p);
    int64_t rest = m->len - e - 1;
    memmove(m->keys + e, m->keys + e + 1, sizeof(ol_str *) * (size_t)rest);
    memmove(m->hashes + e, m->hashes + e + 1, sizeof(uint64_t) * (size_t)rest);
    memmove(m->vals + e, m->vals + e + 1, sizeof(ol_slot) * (size_t)rest);
    m->len--;
    ol_map_reindex(m);
    ol_map_forget(m);
    return m;
}
static ol_map *ol_map_without_s(ol_map *m, const ol_str *k) { return ol_map_without_e(m, ol_map_find_s(m, k)); }
static ol_map *ol_map_without_i(ol_map *m, int64_t k) { return ol_map_without_e(m, ol_map_find_i(m, k)); }

static ol_list *ol_map_keys(const ol_map *m) {
    ol_list *l = ol_list_new(m->len, 1);
    for (int64_t i = 0; i < m->len; i++) l->data[i].p = ol_retain(m->keys[i]);
    l->len = m->len;
    return l;
}
static ol_list *ol_map_values(const ol_map *m) {
    ol_list *l = ol_list_new(m->len, m->heap);
    memcpy(l->data, m->vals, sizeof(ol_slot) * (size_t)m->len);
    if (m->heap)
        for (int64_t i = 0; i < m->len; i++) ol_retain(l->data[i].p);
    l->len = m->len;
    return l;
}

/* ---- records ------------------------------------------------------------------- */

static ol_rec *ol_rec_new(int64_t n, uint64_t heap, int32_t shape) {
    ol_rec *r;
    if (n <= OL_REC_POOL && ol_rec_free[n]) {
        r = (ol_rec *)ol_rec_free[n];
        ol_rec_free[n] = *(void **)r;
    } else {
        r = (ol_rec *)ol_alloc(sizeof(ol_rec) + sizeof(ol_slot) * (size_t)n);
    }
    r->h.rc = 1;
    r->h.tag = OL_TAG_REC;
    ol_track(r);
    r->n = (int32_t)n;
    r->shape = shape;
    r->heap = heap;
    memset(r->f, 0, sizeof(ol_slot) * (size_t)n);
    return r;
}

static ol_rec *ol_rec_unshare(ol_rec *r) {
    ol_rec *c = ol_rec_new(r->n, r->heap, r->shape);
    memcpy(c->f, r->f, sizeof(ol_slot) * (size_t)r->n);
    for (int64_t i = 0; i < r->n; i++)
        if (r->heap >> i & 1) ol_retain(c->f[i].p);
    ol_release(r);
    return c;
}

/* Tuples, Results and enum values are records too: a tuple has the shape
 * OL_TUPLE, a Result OL_OK or OL_ERR (one slot), an enum value its
 * variant's number. */
enum { OL_TUPLE = -1, OL_OK = -2, OL_ERR = -3 };

OL_COLD static void ol_fail_tuple_index(int64_t i, int64_t len) {
    ol_fail_fmt2("Index %lld out of bounds for tuple of length %lld", i, len);
}
OL_INLINE ol_slot ol_tuple_get(const ol_rec *t, int64_t i, uint64_t ln) {
    if (OL_UNLIKELY((uint64_t)i >= (uint64_t)t->n)) { OL_AT(ln); ol_fail_tuple_index(i, t->n); }
    return t->f[i];
}

OL_INLINE ol_rec *ol_rec_own(ol_rec *r) {
    if (OL_UNLIKELY(r->h.rc != 1)) return ol_rec_unshare(r);
    return r;
}


/* ---- The string and collection library (str.*, col.* and the bare
 * list builtins), as olang's stdlib defines them. Positions are counted
 * in Unicode scalars, as olang counts them. */

/* "<who> <n> is negative: a position counts from 0", the slices' error. */
OL_COLD static void ol_fail_negative(const char *who, int64_t n) {
    char msg[160];
    snprintf(msg, sizeof msg, "%s %lld is negative: a position counts from 0", who, (long long)n);
    ol_fail(msg);
}

/* The byte offset of character `n`, counting from byte `from` (which is
 * character `from_char`); the length past the end. */
static int64_t ol_char_to_byte(const ol_str *s, int64_t from, int64_t from_char, int64_t n) {
    int64_t count = from_char;
    for (int64_t at = from; at < s->len; at++) {
        if (((unsigned char)s->data[at] & 0xC0) != 0x80) {
            if (count == n) return at;
            count++;
        }
    }
    return s->len;
}

/* The characters `a` to `b` (both checked non-negative); clamped. */
static ol_str *ol_str_substring(const ol_str *s, int64_t a, int64_t b) {
    int64_t start = ol_char_to_byte(s, 0, 0, a);
    int64_t end = b <= a ? start : ol_char_to_byte(s, start, a, b);
    return ol_str_new(s->data + start, end > start ? end - start : 0);
}

/* The byte offset of the first `sub` at or after `from`, or -1. */
static int64_t ol_str_find(const ol_str *s, const ol_str *sub, int64_t from) {
    if (sub->len == 0) return from <= s->len ? from : -1;
    if (sub->len > s->len - from) return -1;
    /* memchr for the first byte, then memcmp: portable (glibc hides
     * memmem without _GNU_SOURCE). */
    const char *p = s->data + from, *end = s->data + s->len - sub->len + 1;
    while (p < end) {
        p = (const char *)memchr(p, (unsigned char)sub->data[0], (size_t)(end - p));
        if (!p) return -1;
        if (memcmp(p, sub->data, (size_t)sub->len) == 0) return (int64_t)(p - s->data);
        p++;
    }
    return -1;
}

static bool ol_str_starts(const ol_str *s, const ol_str *p) {
    return p->len <= s->len && memcmp(s->data, p->data, (size_t)p->len) == 0;
}

static bool ol_str_ends(const ol_str *s, const ol_str *p) {
    return p->len <= s->len && memcmp(s->data + s->len - p->len, p->data, (size_t)p->len) == 0;
}

/* The scalar at byte `i` of valid UTF-8, and its length in `*n`. */
static uint32_t ol_utf8_at(const char *d, int64_t i, int *n) {
    unsigned char c = (unsigned char)d[i];
    if (c < 0x80) { *n = 1; return c; }
    if (c < 0xE0) { *n = 2; return ((uint32_t)(c & 0x1F) << 6) | ((unsigned char)d[i + 1] & 0x3F); }
    if (c < 0xF0) {
        *n = 3;
        return ((uint32_t)(c & 0x0F) << 12) | ((uint32_t)((unsigned char)d[i + 1] & 0x3F) << 6) |
               ((unsigned char)d[i + 2] & 0x3F);
    }
    *n = 4;
    return ((uint32_t)(c & 0x07) << 18) | ((uint32_t)((unsigned char)d[i + 1] & 0x3F) << 12) |
           ((uint32_t)((unsigned char)d[i + 2] & 0x3F) << 6) | ((unsigned char)d[i + 3] & 0x3F);
}

/* Unicode White_Space, what Rust's `char::is_whitespace` (and so
 * olang's trim) tests. */
static bool ol_is_space(uint32_t c) {
    return (c >= 0x09 && c <= 0x0D) || c == 0x20 || c == 0x85 || c == 0xA0 || c == 0x1680 ||
           (c >= 0x2000 && c <= 0x200A) || c == 0x2028 || c == 0x2029 || c == 0x202F ||
           c == 0x205F || c == 0x3000;
}

/* The bounds of `s` without leading (`lead`) and trailing (`trail`)
 * white space. */
static void ol_trim_bounds(const ol_str *s, bool lead, bool trail, int64_t *a, int64_t *b) {
    int64_t i = 0, j = s->len;
    int n;
    if (lead)
        while (i < j && ol_is_space(ol_utf8_at(s->data, i, &n))) i += n;
    if (trail)
        while (j > i) {
            int64_t k = j - 1;
            while (k > i && ((unsigned char)s->data[k] & 0xC0) == 0x80) k--;
            if (!ol_is_space(ol_utf8_at(s->data, k, &n))) break;
            j = k;
        }
    *a = i;
    *b = j;
}

static ol_str *ol_str_trim(ol_str *s, bool lead, bool trail) {
    int64_t a, b;
    ol_trim_bounds(s, lead, trail, &a, &b);
    if (a == 0 && b == s->len) return (ol_str *)ol_retain(s);
    return ol_str_new(s->data + a, b - a);
}

/* Each character as a string of its own. */
static ol_list *ol_str_chars(const ol_str *s) {
    ol_list *l = ol_list_new(s->len, 1);
    int n;
    for (int64_t i = 0; i < s->len; i += n) {
        ol_utf8_at(s->data, i, &n);
        ol_list_push(l, (ol_slot){.p = ol_str_new(s->data + i, n)});
    }
    return l;
}

/* `s` cut at each `sep`. An empty `sep` gives the characters when
 * `chars` is set (`str.split`) and otherwise what Rust's `split("")`
 * gives (the bare `split`): an empty string, each character, an empty
 * string. */
static ol_list *ol_str_split(const ol_str *s, const ol_str *sep, bool chars) {
    if (sep->len == 0) {
        if (chars) return ol_str_chars(s);
        ol_list *l = ol_list_new(s->len + 2, 1);
        ol_list_push(l, (ol_slot){.p = ol_str_new("", 0)});
        int n;
        for (int64_t i = 0; i < s->len; i += n) {
            ol_utf8_at(s->data, i, &n);
            ol_list_push(l, (ol_slot){.p = ol_str_new(s->data + i, n)});
        }
        ol_list_push(l, (ol_slot){.p = ol_str_new("", 0)});
        return l;
    }
    ol_list *l = ol_list_new(4, 1);
    int64_t at = 0;
    for (;;) {
        int64_t hit = ol_str_find(s, sep, at);
        if (hit < 0) break;
        ol_list_push(l, (ol_slot){.p = ol_str_new(s->data + at, hit - at)});
        at = hit + sep->len;
    }
    ol_list_push(l, (ol_slot){.p = ol_str_new(s->data + at, s->len - at)});
    return l;
}

/* The character position of the first `sub`, or `()`. */
static ol_opt ol_str_index_of(const ol_str *s, const ol_str *sub) {
    int64_t hit = ol_str_find(s, sub, 0);
    if (hit < 0) return (ol_opt){0};
    int64_t n = 0;
    for (int64_t i = 0; i < hit; i++)
        if (((unsigned char)s->data[i] & 0xC0) != 0x80) n++;
    return (ol_opt){1, {.i = n}};
}

/* `str.last_index_of`: the character position of the last `sub` (an
 * empty one is found at the end), as Rust's `rfind`. */
/* str.pad_start / str.pad_end: `s` filled to `target` characters with
 * `pad` repeated (its characters in turn), at the start or the end. */
static ol_str *ol_str_pad(const ol_str *s, int64_t target, const ol_str *pad, int start, uint64_t ln) {
    int64_t current = 0;
    for (int64_t i = 0; i < s->len; i++) current += ((unsigned char)s->data[i] & 0xC0) != 0x80;
    if (target <= current || pad->len == 0) return (ol_str *)ol_retain((void *)s);
    if (target > ((int64_t)1 << 28)) {
        char msg[160];
        snprintf(msg, sizeof msg, "str.%s: a width of %lld is more than a string holds (268435456 at most)",
                 start ? "pad_start" : "pad_end", (long long)target);
        OL_AT(ln);
        ol_fail(msg);
    }
    int64_t needed = target - current;
    ol_buf b = {0};
    if (!start) ol_buf_put(&b, s->data, s->len);
    for (int64_t i = 0; needed > 0; needed--) {
        int64_t j = i + 1;
        while (j < pad->len && ((unsigned char)pad->data[j] & 0xC0) == 0x80) j++;
        ol_buf_put(&b, pad->data + i, j - i);
        i = j < pad->len ? j : 0;
    }
    if (start) ol_buf_put(&b, s->data, s->len);
    return ol_buf_finish(&b);
}

/* str.fixed: `x` (or the Int `n`, when `is_int`) with `digits` decimals,
 * never a negative zero; an Int with none keeps its exact digits. */
static ol_str *ol_str_fixed(int is_int, double x, int64_t n, int64_t digits, uint64_t ln) {
    char buf[400];
    if (digits < 0 || digits > 20) {
        snprintf(buf, sizeof buf, "str.fixed: digits must be between 0 and 20, got %lld", (long long)digits);
        OL_AT(ln);
        ol_fail(buf);
    }
    if (is_int && digits == 0) {
        int k = snprintf(buf, sizeof buf, "%lld", (long long)n);
        return ol_str_new(buf, k);
    }
    if (is_int) x = (double)n;
    int k = snprintf(buf, sizeof buf, "%.*f", (int)digits, x);
    const char *p = buf;
    if (buf[0] == '-') {
        bool zero = true;
        for (int i = 1; i < k; i++) {
            if (buf[i] != '0' && buf[i] != '.') zero = false;
        }
        if (zero) p = buf + 1, k--;
    }
    return ol_str_new(p, k);
}

/* str.lines: the lines of `s` without their endings ("\n" or "\r\n"); a
 * final ending starts no line. */
static ol_list *ol_str_lines(const ol_str *s) {
    ol_list *l = ol_list_new(4, 1);
    int64_t at = 0;
    while (at < s->len) {
        const char *nl = memchr(s->data + at, '\n', (size_t)(s->len - at));
        int64_t end = nl ? nl - s->data : s->len;
        int64_t cut = end;
        if (nl && cut > at && s->data[cut - 1] == '\r') cut--;
        ol_list_push(l, (ol_slot){.p = ol_str_new(s->data + at, cut - at)});
        at = end + 1;
    }
    return l;
}

static ol_opt ol_str_last_index_of(const ol_str *s, const ol_str *sub) {
    int64_t hit = -1;
    for (int64_t i = s->len - sub->len; i >= 0; i--) {
        if (memcmp(s->data + i, sub->data, (size_t)sub->len) == 0) { hit = i; break; }
    }
    if (hit < 0) return (ol_opt){0};
    int64_t n = 0;
    for (int64_t i = 0; i < hit; i++)
        if (((unsigned char)s->data[i] & 0xC0) != 0x80) n++;
    return (ol_opt){1, {.i = n}};
}

/* Every `from` replaced by `to`; an empty `from` matches before each
 * character and at the end, as Rust's `replace` does. */
static ol_str *ol_str_replace(const ol_str *s, const ol_str *from, const ol_str *to) {
    ol_buf b = {0};
    if (from->len == 0) {
        int n;
        ol_buf_put(&b, to->data, to->len);
        for (int64_t i = 0; i < s->len; i += n) {
            ol_utf8_at(s->data, i, &n);
            ol_buf_put(&b, s->data + i, n);
            ol_buf_put(&b, to->data, to->len);
        }
        return ol_buf_finish(&b);
    }
    int64_t at = 0;
    for (;;) {
        int64_t hit = ol_str_find(s, from, at);
        if (hit < 0) break;
        ol_buf_put(&b, s->data + at, hit - at);
        ol_buf_put(&b, to->data, to->len);
        at = hit + from->len;
    }
    ol_buf_put(&b, s->data + at, s->len - at);
    return ol_buf_finish(&b);
}

/* The longest string or list olang builds (`MAX_BUILT_LEN`). */
#define OL_MAX_BUILT ((int64_t)1 << 28)

static ol_str *ol_str_repeat(const ol_str *s, int64_t n) {
    char msg[200];
    if (n < 0) ol_fail("str.repeat: count cannot be negative");
    if (s->len && n > OL_MAX_BUILT / s->len) {
        snprintf(msg, sizeof msg,
                 "str.repeat: %lld copies of %lld bytes is more than a string holds (%lld bytes at most)",
                 (long long)n, (long long)s->len, (long long)OL_MAX_BUILT);
        ol_fail(msg);
    }
    ol_buf b = {0};
    for (int64_t i = 0; i < n; i++) ol_buf_put(&b, s->data, s->len);
    return ol_buf_finish(&b);
}

/* A list of strings joined by `sep`. */
static ol_str *ol_str_join(const ol_list *l, const ol_str *sep) {
    ol_buf b = {0};
    for (int64_t i = 0; i < l->len; i++) {
        if (i) ol_buf_put(&b, sep->data, sep->len);
        const ol_str *x = (const ol_str *)l->data[i].p;
        ol_buf_put(&b, x->data, x->len);
    }
    return ol_buf_finish(&b);
}

/* `str.parse_int`: Ok(n), or Err with olang's message. */
static ol_rec *ol_str_parse_int(const ol_str *s) {
    int64_t a, b;
    ol_trim_bounds(s, true, true, &a, &b);
    int64_t i = a;
    bool neg = false;
    if (i < b && (s->data[i] == '+' || s->data[i] == '-')) neg = s->data[i++] == '-';
    bool ok = i < b;
    uint64_t v = 0;
    uint64_t lim = neg ? (uint64_t)INT64_MAX + 1 : (uint64_t)INT64_MAX;
    for (; ok && i < b; i++) {
        char c = s->data[i];
        if (c < '0' || c > '9' || v > (lim - (uint64_t)(c - '0')) / 10) ok = false;
        else v = v * 10 + (uint64_t)(c - '0');
    }
    if (ok) {
        ol_rec *r = ol_rec_new(1, UINT64_C(0), -2);
        r->f[0].i = neg ? (int64_t)(0 - v) : (int64_t)v;
        return r;
    }
    ol_buf m = {0};
    ol_buf_put(&m, "cannot parse '", 14);
    ol_buf_put(&m, s->data + a, b - a);
    ol_buf_put(&m, "' as an integer", 15);
    ol_rec *r = ol_rec_new(1, UINT64_C(1), -3);
    r->f[0].p = ol_buf_finish(&m);
    return r;
}

/* The character at position `i` (checked non-negative), or NULL. */
static ol_str *ol_str_char_at(const ol_str *s, int64_t i) {
    int64_t at = ol_char_to_byte(s, 0, 0, i);
    if (at >= s->len) return NULL;
    int n;
    ol_utf8_at(s->data, at, &n);
    return ol_str_new(s->data + at, n);
}

/* `s[i]`: the character at position `i`, or olang's error. */
static ol_str *ol_str_index(const ol_str *s, int64_t i, uint64_t ln) {
    ol_str *c = i >= 0 ? ol_str_char_at(s, i) : NULL;
    if (OL_UNLIKELY(!c)) {
        OL_AT(ln);
        ol_fail_fmt2("Index %lld out of bounds for string of length %lld", (long long)i, (long long)ol_str_len(s));
    }
    return c;
}

/* The first or last character, or NULL for an empty string. */
static ol_str *ol_str_end_char(const ol_str *s, bool first) {
    if (s->len == 0) return NULL;
    int64_t at = 0;
    if (!first) {
        at = s->len - 1;
        while (at > 0 && ((unsigned char)s->data[at] & 0xC0) == 0x80) at--;
    }
    int n;
    ol_utf8_at(s->data, at, &n);
    return ol_str_new(s->data + at, n);
}

/* Non-overlapping occurrences of `sub` (0 for an empty one). */
static int64_t ol_str_count(const ol_str *s, const ol_str *sub) {
    if (sub->len == 0) return 0;
    int64_t n = 0, at = 0;
    for (;;) {
        int64_t hit = ol_str_find(s, sub, at);
        if (hit < 0) return n;
        n++;
        at = hit + sub->len;
    }
}

/* Elements `from` to `to` (both clamped to the list) as a new list. */
static ol_list *ol_list_range(const ol_list *l, int64_t from, int64_t to) {
    if (to > l->len) to = l->len;
    if (from > to) from = to;
    int64_t n = to - from;
    ol_list *c = ol_list_new(n, l->heap);
    if (n) memcpy(c->data, l->data + from, sizeof(ol_slot) * (size_t)n);
    c->len = n;
    if (l->heap)
        for (int64_t i = 0; i < n; i++) ol_retain(c->data[i].p);
    return c;
}

static ol_list *ol_list_reversed(const ol_list *l) {
    ol_list *c = ol_list_new(l->len, l->heap);
    for (int64_t i = l->len - 1; i >= 0; i--) {
        if (l->heap) ol_retain(l->data[i].p);
        c->data[c->len++] = l->data[i];
    }
    return c;
}

/* A stable merge sort of `n` slots by `cmp` (Int 0, Float 1, String 2),
 * with `keys` beside them when sorting by key (`col.sort_by`). */
static int ol_slot_cmp(ol_slot a, ol_slot b, int kind) {
    switch (kind) {
    case 0: return a.i < b.i ? -1 : a.i > b.i;
    case 1: return a.f < b.f ? -1 : a.f > b.f;
    default: return ol_str_cmp((const ol_str *)a.p, (const ol_str *)b.p);
    }
}

static void ol_merge_sort(ol_slot *keys, ol_slot *vals, ol_slot *tk, ol_slot *tv, int64_t n, int kind) {
    if (n < 2) return;
    int64_t h = n / 2;
    ol_merge_sort(keys, vals, tk, tv, h, kind);
    ol_merge_sort(keys + h, vals + h, tk, tv, n - h, kind);
    if (ol_slot_cmp(keys[h - 1], keys[h], kind) <= 0) return;
    int64_t i = 0, j = h, k = 0;
    while (i < h && j < n) {
        if (ol_slot_cmp(keys[j], keys[i], kind) < 0) { tk[k] = keys[j]; tv[k++] = vals[j++]; }
        else { tk[k] = keys[i]; tv[k++] = vals[i++]; }
    }
    while (i < h) { tk[k] = keys[i]; tv[k++] = vals[i++]; }
    while (j < n) { tk[k] = keys[j]; tv[k++] = vals[j++]; }
    memcpy(keys, tk, sizeof(ol_slot) * (size_t)n);
    memcpy(vals, tv, sizeof(ol_slot) * (size_t)n);
}

/* The list sorted (`sort`), or sorted by `keys` (`col.sort_by`; the keys
 * are consumed: a heap key list is released by the caller). */
static ol_list *ol_list_sorted(const ol_list *l, ol_list *keys, int kind) {
    ol_list *c = ol_list_range(l, 0, l->len);
    int64_t n = c->len;
    ol_slot *k = keys ? keys->data : c->data;
    ol_slot *tk = (ol_slot *)malloc(sizeof(ol_slot) * (size_t)(n ? n : 1));
    ol_slot *tv = (ol_slot *)malloc(sizeof(ol_slot) * (size_t)(n ? n : 1));
    ol_merge_sort(k, c->data, tk, tv, n, kind);
    free(tk);
    free(tv);
    return c;
}

/* `range(...)` of `nargs` arguments, as a list. */
static ol_list *ol_range_list(int64_t a, int64_t b, int64_t step, int nargs) {
    char msg[160];
    __int128 too = -1;
    if (nargs == 1 && b > OL_MAX_BUILT) too = b;
    if (nargs == 2) {
        int64_t d;
        if (__builtin_sub_overflow(b, a, &d)) d = a < 0 ? INT64_MAX : INT64_MIN;
        if (d > OL_MAX_BUILT) too = d;
    }
    if (nargs == 3) {
        if (step == 0) ol_fail("range: step cannot be zero");
        __int128 span = ((__int128)b - (__int128)a) / (__int128)step;
        if (span > OL_MAX_BUILT) too = span > INT64_MAX ? INT64_MAX : span;
    }
    if (too >= 0) {
        snprintf(msg, sizeof msg, "range: %lld elements is more than a list holds (%lld at most)",
                 (long long)too, (long long)OL_MAX_BUILT);
        ol_fail(msg);
    }
    __int128 count = 0;
    if ((step > 0 && a < b) || (step < 0 && a > b)) {
        __int128 d = (__int128)b - (__int128)a;
        if (d < 0) d = -d;
        __int128 s = step < 0 ? -(__int128)step : (__int128)step;
        count = (d + s - 1) / s;
    }
    ol_list *l = ol_list_new((int64_t)count, 0);
    int64_t i = a;
    while ((step > 0 && i < b) || (step < 0 && i > b)) {
        ol_list_push(l, (ol_slot){.i = i});
        if (__builtin_add_overflow(i, step, &i)) break;
    }
    return l;
}

/* ---- values of several kinds (`Dyn`) ----------------------------------
 * A one-slot record whose shape is the value's class (infer.rs
 * `dyn_class`): 1 Int, 2 Float, 3 Bool, 4 String, 5 List, 6 Map,
 * 7 record, 8 tuple, 9 Result. `()` is NULL, as a heap kind's `()` is,
 * so a place that may be `()` needs nothing more. */
static ol_rec *ol_dyn_new(int32_t cls, int heap, ol_slot v) {
    ol_rec *r = ol_rec_new(1, heap ? UINT64_C(1) : UINT64_C(0), cls);
    r->f[0] = v;
    return r;
}
OL_INLINE int32_t ol_dyn_class(const ol_rec *x) { return x ? x->shape : 0; }
/* A heap value or NULL (`()`), owned, as a Dyn. */
static ol_rec *ol_dyn_of_ptr(int32_t cls, void *p) {
    return p ? ol_dyn_new(cls, 1, (ol_slot){.p = p}) : NULL;
}
static ol_rec *ol_dyn_of_opt(int32_t cls, ol_opt o) {
    return o.has ? ol_dyn_new(cls, 0, o.v) : NULL;
}
/* A kind's number (its class in the low 5 bits): the program defines the
 * names its classes do not give (a struct's, an enum's, a function's). */
static const char *ol_dyn_tag_name(int32_t tag);
/* The name olang's errors give a Dyn's kind. */
static const char *ol_dyn_name(const ol_rec *x) {
    static const char *const names[] = {"Unit", "Int", "Float", "Bool", "String", "List", "Map",
                                        "Object", "Tuple", "Result", "Struct", "Enum", "Function"};
    int32_t t = ol_dyn_class(x);
    const char *n = ol_dyn_tag_name(t);
    if (n) return n;
    int32_t c = t & 31;
    return c >= 0 && c < 13 ? names[c] : "Unit";
}
/* A box renumbered from a kind's number in one Dyn to its number in
 * another (`n` pairs); takes and gives a count. */
static ol_rec *ol_dyn_retag(ol_rec *x, int n, const int32_t *from, const int32_t *to) {
    if (!x) return x;
    for (int i = 0; i < n; i++) {
        if (x->shape != from[i]) continue;
        ol_rec *r = ol_rec_new(1, x->heap, to[i]);
        r->f[0] = x->f[0];
        if (x->heap) ol_retain(r->f[0].p);
        ol_release(x);
        return r;
    }
    return x;
}

#ifdef OL_ISLAND
/* After an error: free every object the call made that is still alive
 * (what its frames owned when the error longjmped past them). A count one
 * of them holds on an object made before the call is given back; the
 * ones among themselves are not, since they all go. */
static void ol_tr_sweep(void) {
    ol_tr_on = 0;
    for (int64_t i = 0; i < ol_tr_cap; i++) {
        ol_obj *o = (ol_obj *)ol_tr[i];
        if (!o || (void *)o == OL_TR_DEAD) continue;
#define OL_GIVE_BACK(c) do { void *c_ = (c); if (c_ && ol_tr_find(c_) < 0) ol_release(c_); } while (0)
        if (o->tag == OL_TAG_LIST) {
            ol_list *l = (ol_list *)o;
            if (l->heap)
                for (int64_t k = 0; k < l->len; k++) OL_GIVE_BACK(l->data[k].p);
        } else if (o->tag == OL_TAG_MAP) {
            ol_map *m = (ol_map *)o;
            for (int64_t k = 0; k < m->len; k++) {
                OL_GIVE_BACK(m->keys[k]);
                if (m->heap) OL_GIVE_BACK(m->vals[k].p);
            }
        } else if (o->tag == OL_TAG_REC) {
            ol_rec *r = (ol_rec *)o;
            for (int64_t k = 0; k < r->n; k++)
                if (r->heap >> k & 1) OL_GIVE_BACK(r->f[k].p);
        }
#undef OL_GIVE_BACK
    }
    for (int64_t i = 0; i < ol_tr_cap; i++) {
        ol_obj *o = (ol_obj *)ol_tr[i];
        if (!o || (void *)o == OL_TR_DEAD) continue;
        if (o->tag == OL_TAG_LIST) {
            free(((ol_list *)o)->data);
        } else if (o->tag == OL_TAG_MAP) {
            ol_map *m = (ol_map *)o;
            free(m->keys);
            free(m->hashes);
            free(m->vals);
            free(m->index);
        }
        free(o);
    }
    ol_tr_end();
}
#endif
