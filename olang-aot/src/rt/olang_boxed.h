/* olang-aot: the C side of boxed values (runtime/src/lib.rs has the rest).
 * A value is one word: odd for an Int, 2/4/6 for (), false, true, any
 * other for olang's own Value behind a reference count. 0 means an error
 * is pending. Operations borrow their operands and return an owned word. */
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <math.h>

/* One translation unit: the program's functions and globals are static.
 * Split into units (OL_UNIT, src/split.rs): functions are external and the
 * globals are defined in the unit that defines OL_OWNS_GLOBALS. */
#ifdef OL_UNIT
#define OL_FN
#ifdef OL_OWNS_GLOBALS
#define OL_VAR
#else
#define OL_VAR extern
#endif
#else
#define OL_FN static
/* used: a constant made once and read nowhere the C compiler can still
   see keeps its store, so the value stays reachable (LeakSanitizer) */
#define OL_VAR static __attribute__((used))
#endif

typedef uintptr_t olv;
typedef struct OlIter OlIter;

#define OLV_UNIT ((olv)2)
#define OLV_FALSE ((olv)4)
#define OLV_TRUE ((olv)6)
/* An argument not given: the callee runs the parameter's default. */
#define OLV_MISSING ((olv)8)
#define OL_MAX_DEPTH 100000

extern olv olr_dup_heap(olv);
extern void olr_drop_heap(olv);
extern void olr_init(int, const char *const *, const char *, const char *);
extern olv olr_declare(const char *);
extern olv olr_raise_unbound(const char *);
extern int64_t olr_type(const char *);
extern olv olr_declare_type(int64_t);
extern olv olr_variant(const char *, const char *, int64_t);
extern olv olr_struct(int64_t, int64_t, const olv *, size_t);
extern olv olr_use(const char *, const char *);
extern olv olr_raise_not_shared(const char *, const char *);
extern int olr_has_member(const char *, const char *);
extern int olr_same_binding(olv, olv);
extern void olr_load_begin(uint32_t);
extern void olr_load_end(void);
extern int olr_load_again(uint32_t);
/* What `ol_loaded` has for a file: 0 before its first `use`. */
#define OL_LOADING 1
#define OL_LOADED 2
extern olv olr_raise_undefined(const char *);
extern olv olr_raise_no_module(const char *, const char *, const char *);
extern void olr_hint(const char *, const char *);
extern olv olr_declare_with(const char *, const char *const *, const olv *, size_t);
extern olv olr_int(int64_t);
extern olv olr_float(double);
extern olv olr_str(const uint8_t *, size_t);
extern olv olr_value_json(const char *);
extern int64_t olr_site(const char *, size_t);
extern olv olr_eval(int64_t, const olv *, size_t);
extern olv olr_binop(int64_t, int32_t, olv, olv);
extern olv olr_raise(const char *);
extern olv olr_raise_condition(olv);
extern olv olr_raise_nomatch(void);
extern olv olr_raise_arity(size_t, size_t);
extern olv olr_raise_depth(void);
extern void olr_die(uint32_t, uint32_t) __attribute__((noreturn));
extern void olr_program_files(const char *const *, size_t, const char *, const char *);
extern void olr_note_frame(const char *, int32_t, int);
extern void olr_note_place(uint32_t, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t, int);
extern int olr_over_range(void);
extern int olr_frame_push(const char *, uint32_t);
extern void olr_frame_pop(void);
extern void olr_exit(int) __attribute__((noreturn));
extern int olr_host(int (*)(void));
extern void olr_depth_at(int32_t *(*)(void));
extern int olr_list_update(olv *, olv, olv, int);
extern int olr_pat_ok(olv, int, olv *);
extern olv olr_call_move(olv, const olv *, size_t);
extern olv olr_neg(int64_t, olv);
extern olv olr_record_shaped(void **, const char **, const olv *, size_t);
extern olv olr_map_of_shaped(void **, const char **, const olv *, size_t);
extern olv olr_add_move(int64_t, olv, olv);
extern olv olr_index_ref(int64_t, olv, olv, olv *);
extern olv olr_field_ref(int64_t, olv, const char *, olv *);
extern int64_t olr_checks(const char *);
extern int olr_check_args(int64_t, const olv *, size_t);
extern int olr_check_value(int64_t, int64_t, olv);
extern int olr_check_ret(int64_t, olv);
extern olv olr_record(const char *const *, const olv *, size_t);
extern olv olr_module(const char *const *, const olv *, size_t);
extern olv olr_module_shaped(void **, const char **, const olv *, size_t);
extern olv olr_map_of(const char *const *, const olv *, size_t);
extern int olr_pat_seq(olv, int, size_t, olv *);
extern int olr_pat_variant(olv, const char *, size_t, olv *);
/* Defined only by a project runtime, which installs its Rust extensions. */
extern void olr_install_extensions(void);
extern olv olr_field(int64_t, olv, const char *);
extern olv olr_index(int64_t, olv, olv);
extern olv olr_list(const olv *, size_t);
extern olv olr_list_get(olv, size_t);
extern olv olr_tuple(const olv *, size_t);
extern olv olr_ok(olv);
extern olv olr_err(olv);
extern int32_t olr_try(olv, olv *);
extern olv olr_template(int64_t, const olv *, size_t);
extern OlIter *olr_iter(olv);
extern OlIter *olr_range_iter(int64_t, olv, olv, int);
extern olv olr_next(OlIter *);
extern void olr_iter_free(OlIter *);
extern olv olr_range(int64_t, olv, olv);
extern olv olr_closure(olv (*)(const olv *, const olv *, size_t), const olv *, size_t, size_t, size_t, int, const char *);
/* Set in a call's count when the caller hands args[0] over to a lambda
   made with olr_closure(..., 1): the lambda then owns it. */
#define OL_HAND0 ((size_t)1 << 62)
extern olv olr_call(olv, const olv *, size_t);
/* olr_call of a builtin the compiler knew: its place in KNOWN_BUILTINS. */
extern olv olr_call_known(int32_t, olv, const olv *, size_t);
extern void olr_name_callee(olv, const char *, int);
extern olv olr_call_named(olv, const olv *, size_t, const char *const *, const olv *, size_t);
extern olv olr_global(int64_t);
extern int32_t olr_same(olv, olv);
extern int olr_poll(void);

#ifdef OL_SAMPLED
/* Built with --profile: while the engine runs a call that can be a builtin's,
 * the stack says which one. profile.c is the other side of this. The variable
 * is assigned by its name: through a pointer, UBSan's null check fails on a
 * thread-local where the linker has made the add before it a lea. */
struct ol_prof_node { struct ol_prof_node *outer; uintptr_t callee; };
extern __thread struct ol_prof_node *volatile ol_prof_top;
extern void ol_prof_note_site(int64_t, const char *);
extern void ol_prof_note_callee(uintptr_t, int64_t);
#ifdef __APPLE__
extern void ol_prof_see_thread(void);
static __thread int ol_prof_seen;
#define OL_PROF_THREAD() do { if (__builtin_expect(!ol_prof_seen, 0)) { ol_prof_seen = 1; ol_prof_see_thread(); } } while (0)
#else
#define OL_PROF_THREAD() ((void)0)
#endif
#define OL_PROF_AROUND(what, call) \
    OL_PROF_THREAD(); \
    struct ol_prof_node node = { ol_prof_top, (what) }; \
    __atomic_signal_fence(__ATOMIC_RELEASE); \
    ol_prof_top = &node; \
    olv r = call; \
    ol_prof_top = node.outer; \
    return r;
#define OL_PROF_INLINE static inline __attribute__((always_inline))
OL_PROF_INLINE olv ol_prof_eval(int64_t s, const olv *v, size_t n) { OL_PROF_AROUND((uintptr_t)s << 1 | 1, olr_eval(s, v, n)) }
OL_PROF_INLINE olv ol_prof_call(olv f, const olv *a, size_t n) { OL_PROF_AROUND(f, olr_call(f, a, n)) }
OL_PROF_INLINE olv ol_prof_call_known(int32_t k, olv f, const olv *a, size_t n) { OL_PROF_AROUND(f, olr_call_known(k, f, a, n)) }
OL_PROF_INLINE olv ol_prof_call_move(olv f, const olv *a, size_t n) { OL_PROF_AROUND(f, olr_call_move(f, a, n)) }
OL_PROF_INLINE olv ol_prof_call_named(olv f, const olv *a, size_t n, const char *const *k, const olv *v, size_t m) { OL_PROF_AROUND(f, olr_call_named(f, a, n, k, v, m)) }
static inline int64_t ol_prof_site(const char *json, size_t n) { int64_t s = olr_site(json, n); ol_prof_note_site(s, json); return s; }
static inline olv ol_prof_global(int64_t s) { olv v = olr_global(s); ol_prof_note_callee(v, s); return v; }
#define olr_eval ol_prof_eval
#define olr_call ol_prof_call
#define olr_call_known ol_prof_call_known
#define olr_call_move ol_prof_call_move
#define olr_call_named ol_prof_call_named
#define olr_site ol_prof_site
#define olr_global ol_prof_global
#endif

OL_VAR __thread uint32_t ol_line;
OL_VAR __thread uint32_t ol_file;
OL_VAR __thread int32_t ol_depth;
/* A place in the source is one number: the line in the low 23 bits, the
 * statement's column above them (0: the last on the line). */
#define OL_P(line, column) ((uint32_t)(line) | (uint32_t)(column) << 23)
#define OL_AT(f, l) (ol_file = (f), ol_line = (l))

#define OL_HEAP(v) ((v) > OLV_MISSING && !((v) & 1))
static inline olv OLV_DUP(olv v) { if (OL_HEAP(v)) olr_dup_heap(v); return v; }
static inline void OLV_DROP(olv v) { if (OL_HEAP(v)) olr_drop_heap(v); }
/* A temp's value handed over: the temp no longer holds it. */
static inline olv ol_take(olv *t) { olv v = *t; *t = 0; return v; }
/* A function's temps as it leaves or starts again. */
static __attribute__((noinline, unused)) void ol_drops(olv *t, int n) {
    for (int i = 0; i < n; i++) { olv v = ol_take(&t[i]); OLV_DROP(v); }
}
/* A global not yet bound reads as (). */
static inline olv ol_g(olv g) { return g ? g : OLV_UNIT; }
static inline void ol_depth_error(void) { olr_raise_depth(); }
/* A top-level function as a value, made once. */
static inline olv ol_fnv(olv *slot, olv (*w)(const olv *, const olv *, size_t), size_t arity, size_t required, int hands, const char *shape) {
    if (!*slot) *slot = olr_closure(w, 0, 0, arity, required, hands, shape);
    return *slot ? *slot : OLV_UNIT;
}

/* For a debugger: `p ol_show(x)` is a value's text, as olang prints it.
   (An Int is the odd word 2n + 1, so in a core dump it is `(long)x >> 1`.) */
#if !defined(OL_UNIT) || defined(OL_OWNS_GLOBALS)
extern const char *olr_show(olv);
__attribute__((used)) const char *ol_show(olv v) { return olr_show(v); }
#endif

#define OL_BOTH_INT(a, b) ((a) & (b) & 1)
static inline olv ol_add(int64_t s, olv a, olv b) {
    int64_t r;
    if (OL_BOTH_INT(a, b) && !__builtin_add_overflow((int64_t)a, (int64_t)b - 1, &r)) return (olv)r;
    return olr_binop(s, 0, a, b);
}
static inline olv ol_sub(int64_t s, olv a, olv b) {
    int64_t r;
    if (OL_BOTH_INT(a, b) && !__builtin_sub_overflow((int64_t)a, (int64_t)b - 1, &r)) return (olv)r;
    return olr_binop(s, 1, a, b);
}
static inline olv ol_mul(int64_t s, olv a, olv b) {
    int64_t r;
    if (OL_BOTH_INT(a, b) && !__builtin_mul_overflow((int64_t)a - 1, (int64_t)b >> 1, &r)) return (olv)(r + 1);
    return olr_binop(s, 2, a, b);
}
/* Int division and remainder truncate, as C's do; a zero divisor and
 * INT64_MIN / -1 go to the runtime, which raises olang's error. */
#define OL_INT_DIVISIBLE(a, b) (OL_BOTH_INT(a, b) && (int64_t)(b) >> 1 != 0 && \
    !((int64_t)(a) >> 1 == INT64_MIN >> 1 && (int64_t)(b) >> 1 == -1))
static inline olv ol_int(int64_t v) { return (olv)(((uint64_t)v << 1) | 1); }
static inline olv ol_div(int64_t s, olv a, olv b) {
    if (OL_INT_DIVISIBLE(a, b)) return ol_int(((int64_t)a >> 1) / ((int64_t)b >> 1));
    return olr_binop(s, 3, a, b);
}
static inline olv ol_mod(int64_t s, olv a, olv b) {
    if (OL_INT_DIVISIBLE(a, b)) return ol_int(((int64_t)a >> 1) % ((int64_t)b >> 1));
    return olr_binop(s, 4, a, b);
}
static inline olv ol_other(int64_t s, olv a, olv b) { return olr_binop(s, -1, a, b); }
#define OL_BOOL(c) ((c) ? OLV_TRUE : OLV_FALSE)
static inline olv ol_eq(int64_t s, olv a, olv b) {
    if (!OL_HEAP(a) && !OL_HEAP(b)) return OL_BOOL(a == b);
    return olr_binop(s, 5, a, b);
}
static inline olv ol_ne(int64_t s, olv a, olv b) {
    if (!OL_HEAP(a) && !OL_HEAP(b)) return OL_BOOL(a != b);
    return olr_binop(s, 6, a, b);
}
static inline olv ol_lt(int64_t s, olv a, olv b) {
    if (OL_BOTH_INT(a, b)) return OL_BOOL((int64_t)a < (int64_t)b);
    return olr_binop(s, 7, a, b);
}
static inline olv ol_le(int64_t s, olv a, olv b) {
    if (OL_BOTH_INT(a, b)) return OL_BOOL((int64_t)a <= (int64_t)b);
    return olr_binop(s, 8, a, b);
}
static inline olv ol_gt(int64_t s, olv a, olv b) {
    if (OL_BOTH_INT(a, b)) return OL_BOOL((int64_t)a > (int64_t)b);
    return olr_binop(s, 9, a, b);
}
static inline olv ol_ge(int64_t s, olv a, olv b) {
    if (OL_BOTH_INT(a, b)) return OL_BOOL((int64_t)a >= (int64_t)b);
    return olr_binop(s, 10, a, b);
}
static inline olv ol_neg(int64_t s, olv a) {
    if ((a & 1) && (int64_t)a != (INT64_MIN | 1)) return (olv)(2 - (int64_t)a);
    return olr_neg(s, a);
}
static inline olv ol_not(int64_t s, olv a) {
    if (a == OLV_TRUE) return OLV_FALSE;
    if (a == OLV_FALSE) return OLV_TRUE;
    return olr_eval(s, &a, 1);
}
/* A literal pattern's test. */
static inline int ol_same(olv a, olv b) {
    if (!OL_HEAP(a) && !OL_HEAP(b)) return a == b;
    return olr_same(a, b);
}
