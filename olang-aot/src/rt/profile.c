/* The profiler of a program built with --profile (profile.rs): linked into
 * that program only. It samples the program's threads by the processor time
 * they use and writes the profile when the program ends, as the document
 * `olang profile --format json` writes.
 *
 * Linux: each thread has a timer on its own processor time, whose signal
 * (SIGPROF) goes to that thread. The handler follows the stack with the
 * unwind tables every binary has (.eh_frame), so the program's code is the
 * same as without the profiler, and puts the addresses in a ring. It calls
 * nothing of the C library that takes a lock or allocates.
 * macOS: a thread of the profiler's own suspends each running thread,
 * follows its frame pointers (all code there keeps them) and lets it go on.
 * While a thread is suspended the profiler takes no lock and allocates
 * nothing: the thread may hold any lock there is.
 *
 * A table the build puts in the binary says which olang function each
 * address is in. `drain` turns addresses into olang frames and adds equal
 * stacks up, so memory grows with the number of different stacks. It uses
 * memory of its own and plain system calls: in a typed program on Linux it
 * runs in the signal handler, for a second thread would make the C library
 * lock on every allocation. */
#define _GNU_SOURCE 1
#define _DARWIN_C_SOURCE 1
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#if defined(__linux__) && defined(__x86_64__)
#include <elf.h>
#include <link.h>
#include <sys/syscall.h>
#include <ucontext.h>
#elif defined(__APPLE__) && defined(__aarch64__)
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#include <mach-o/ldsyms.h>
#else
#error "--profile is for Linux on x86_64 and macOS on arm64"
#endif

#define INTERVAL_US 1000
#define DRAIN_EVERY_MS 10
/* Frames kept of one stack, from the innermost. */
#define MOST_FRAMES 1000
#define RING_SLOTS 1024u
#define MOST_NODES (1u << 21)
#define MOST_NAMES 4096u
#define MOST_SITES (1u << 20)

#define load(p) __atomic_load_n((p), __ATOMIC_ACQUIRE)
#define store(p, v) __atomic_store_n((p), (v), __ATOMIC_RELEASE)

static void *reserve(size_t size) {
    int flags = MAP_PRIVATE | MAP_ANON;
#ifdef MAP_NORESERVE
    flags |= MAP_NORESERVE;
#endif
    void *p = mmap(NULL, size, PROT_READ | PROT_WRITE, flags, -1, 0);
    return p == MAP_FAILED ? NULL : p;
}

/* ---- calls into the engine ------------------------------------------------ */

/* olang_boxed.h puts one of these on the stack around each call that can run
 * a builtin: the value called, or an odd number for a site (2 * id + 1). The
 * sampler finds it by its address, which is inside the calling frame. */
struct ol_prof_node {
    struct ol_prof_node *outer;
    uintptr_t callee;
};
__thread struct ol_prof_node *volatile ol_prof_top;

static const char **sites;
/* builtins as values: the word, and its site */
#define CALLEES (1u << 14)
static struct { uintptr_t word; uint32_t site; } callees[CALLEES];
#define CALLEE_SLOT(word) ((uint32_t)((uint64_t)(word) * 0x9e3779b97f4a7c15u >> 50))

void ol_prof_note_site(int64_t id, const char *json) {
    if (sites && id >= 0 && id < MOST_SITES) store(&sites[id], json);
}

void ol_prof_note_callee(uintptr_t word, int64_t id) {
    if (word <= 8 || (word & 1) || id < 0) return;
    for (uint32_t k = CALLEE_SLOT(word), tries = 0; tries < 64; k++, tries++) {
        uintptr_t *slot = &callees[k % CALLEES].word, empty = 0;
        if (load(slot) == word) return;
        if (__atomic_compare_exchange_n(slot, &empty, 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
            callees[k % CALLEES].site = (uint32_t)id;
            store(slot, word);
            return;
        }
    }
}

static const char *site_of(uintptr_t callee) {
    if (callee & 1) return callee >> 1 < MOST_SITES ? load(&sites[callee >> 1]) : NULL;
    for (uint32_t k = CALLEE_SLOT(callee), tries = 0; tries < 64; k++, tries++) {
        uintptr_t word = load(&callees[k % CALLEES].word);
        if (word == callee) return load(&sites[callees[k % CALLEES].site]);
        if (word == 0) return NULL;
    }
    return NULL;
}

/* ---- the ring ------------------------------------------------------------- */

/* An entry of a stack is an address, or with one of these bits: */
#define CALLEE ((uintptr_t)1 << 63) /* what the frames before it were called as */
#define LINK ((uintptr_t)1 << 62)   /* the link register: perhaps the caller */

struct sample {
    uint32_t ready; /* the slot's turn, plus 1, once it is written */
    uint32_t count;
    uint32_t weight;
    uint32_t cut; /* the stack was deeper */
    uintptr_t at[MOST_FRAMES];
};
static struct sample *ring;
static uint32_t ring_head, ring_tail;
static uint32_t stopping;
static uint64_t lost;

static struct sample *claim(uint32_t *turn) {
    uint32_t head = load(&ring_head);
    do {
        if (head - load(&ring_tail) >= RING_SLOTS) return NULL;
    } while (!__atomic_compare_exchange_n(&ring_head, &head, head + 1, 1, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE));
    *turn = head;
    return &ring[head % RING_SLOTS];
}

/* ---- the table of olang functions ------------------------------------------ */

/* Written by profile.rs, which has the same list of fields. A section of a
 * file can start at any byte. */
#define UNALIGNED __attribute__((packed))
struct UNALIGNED table {
    char magic[8];
    uint32_t frames, nodes, ranges, strings;
    uint32_t program, version, boxed, size;
};
struct UNALIGNED table_frame { uint32_t name, file, line, kind; };
struct UNALIGNED table_node { uint32_t frame, outer; };  /* outer: a node plus 1 */
struct UNALIGNED table_range { uint32_t start, node; };  /* node: plus 1, 0 for none */
enum { TYPED, BOXED, RUNTIME, HIDDEN };

static const struct table *table;
static const struct table_frame *table_frames;
static const struct table_node *table_nodes;
static const struct table_range *table_ranges;
static const char *table_strings;
static uintptr_t image_base;

static bool use_table(const void *at, size_t size) {
    const struct table *t = at;
    if (size < sizeof *t || memcmp(t->magic, "OLPROF01", 8) != 0 || t->size > size) return false;
    table_frames = (const void *)(t + 1);
    table_nodes = (const void *)(table_frames + t->frames);
    table_ranges = (const void *)(table_nodes + t->nodes);
    table_strings = (const void *)(table_ranges + t->ranges);
    table = t;
    return true;
}

/* The node of an address plus 1, 0 when no olang function has it. */
static uint32_t node_at(uintptr_t pc) {
    uintptr_t off = pc - image_base;
    if (off > UINT32_MAX) return 0;
    uint32_t lo = 0, hi = table->ranges;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2;
        if (table_ranges[mid].start <= off) lo = mid + 1;
        else hi = mid;
    }
    return lo ? table_ranges[lo - 1].node : 0;
}

#ifdef __APPLE__
/* The function an address is in, whatever is inlined there. */
static uint32_t outermost(uint32_t node) {
    while (node && table_nodes[node - 1].outer) node = table_nodes[node - 1].outer;
    return node;
}
#endif

/* ---- stacks added up -------------------------------------------------------- */

struct node { uint32_t outer, frame; uint64_t self; };
static struct node *nodes; /* 0 is the root */
static uint32_t node_count = 1;
static uint32_t *node_index; /* a hash table of nodes, twice their number */

/* Frames the table does not have: builtins, by name. */
static struct { const char *text; uint32_t len; } names[MOST_NAMES];
static uint32_t name_count;
static uint32_t name_index[MOST_NAMES * 2];

static uint32_t frame_named(const char *text, uint32_t len) {
    uint32_t hash = 2166136261u;
    for (uint32_t k = 0; k < len; k++) hash = (hash ^ (uint8_t)text[k]) * 16777619u;
    for (uint32_t k = hash;; k++) {
        uint32_t *slot = &name_index[k % (MOST_NAMES * 2)];
        if (*slot == 0) {
            if (name_count == MOST_NAMES) return table->frames; /* the first: <runtime> */
            names[name_count].text = text;
            names[name_count].len = len;
            *slot = ++name_count;
            return table->frames + name_count - 1;
        }
        if (names[*slot - 1].len == len && memcmp(names[*slot - 1].text, text, len) == 0) return table->frames + *slot - 1;
    }
}

static uint32_t kind_of(uint32_t frame) { return frame < table->frames ? table_frames[frame].kind : RUNTIME; }

static const char *after(const char *text, const char *prefix) {
    size_t n = strlen(prefix);
    return strncmp(text, prefix, n) == 0 ? text + n : NULL;
}

#define NO_FRAME UINT32_MAX

/* The frame of a builtin from its site, an expression as JSON:
 * {"Identifier":"map_set"}, {"FieldAccess":{"object":{"Identifier":"str"},
 * "field":"to_upper"}}. NO_FRAME when it is another kind of expression. */
static uint32_t site_frame(const char *json) {
    static char made[1u << 16];
    static uint32_t used;
    const char *at, *rest;
    while ((rest = after(json, "{\"Call\":{\"callee\":")) != NULL) json = rest;
    if ((at = after(json, "{\"Identifier\":\"")) != NULL)
        return after(at, "__") ? NO_FRAME : frame_named(at, (uint32_t)strcspn(at, "\""));
    if ((at = after(json, "{\"FieldAccess\":{\"object\":{\"Identifier\":\"")) == NULL) return NO_FRAME;
    size_t module = strcspn(at, "\"");
    const char *field = after(at + module, "\"},\"field\":\"");
    if (!field) return NO_FRAME;
    size_t member = strcspn(field, "\"");
    /* a method of a value */
    if (after(at, "__") || used + module + 1 + member > sizeof made) return frame_named(field, (uint32_t)member);
    char *out = made + used;
    memcpy(out, at, module);
    out[module] = '.';
    memcpy(out + module + 1, field, member);
    uint32_t len = (uint32_t)(module + 1 + member), frame = frame_named(out, len);
    if (names[frame - table->frames].text == out) used += len; /* a new one */
    return frame;
}

/* What the engine was called as, when it is a builtin. Few are asked for,
 * over and over. */
static uint32_t callee_frame(uintptr_t callee) {
    static struct { uintptr_t callee; uint32_t frame; } known[1024];
    uint32_t k = (uint32_t)((uint64_t)callee * 0x9e3779b97f4a7c15u >> 54);
    if (known[k].callee == callee) return known[k].frame;
    const char *json = site_of(callee);
    if (!json) return NO_FRAME;
    known[k].callee = callee;
    return known[k].frame = site_frame(json);
}

static uint32_t child(uint32_t outer, uint32_t frame) {
    uint64_t hash = ((uint64_t)outer << 32 | frame) * 0x9e3779b97f4a7c15u;
    for (uint32_t k = (uint32_t)(hash >> 42);; k++) {
        uint32_t *slot = &node_index[k % (MOST_NODES * 2)];
        if (*slot == 0) {
            if (node_count == MOST_NODES) return NO_FRAME;
            nodes[node_count].outer = outer;
            nodes[node_count].frame = frame;
            return *slot = node_count++;
        }
        if (nodes[*slot].outer == outer && nodes[*slot].frame == frame) return *slot;
    }
}

/* Add one sample: its addresses as olang frames, the engine's between them
 * as one frame for the builtin called. */
static void add(const struct sample *s) {
    static uint32_t found[MOST_FRAMES * 2 + 2];
    static bool certain[MOST_FRAMES * 2 + 2];
    if (!s->weight) return;
    uint32_t n = 0;
    uint32_t engine = NO_FRAME; /* the last engine frame of `found` */
    bool in_engine = false, olang = false;
    uint32_t since = 0; /* olang addresses after it */
    for (uint32_t k = 0; k < s->count && n + 1 < MOST_FRAMES * 2; k++) {
        uintptr_t at = s->at[k];
        if (at & CALLEE) {
            if (engine != NO_FRAME && since <= 1) {
                uint32_t frame = callee_frame(at & ~CALLEE);
                if (frame != NO_FRAME) {
                    found[engine] = frame;
                    certain[engine] = true;
                }
                engine = NO_FRAME;
            }
            continue;
        }
        uint32_t node;
#ifdef __APPLE__
        if (at & LINK) {
            /* the caller, if the innermost function has not made its frame:
             * not the next frame's again, and not left by a call made here */
            at &= ~LINK;
            uint32_t next = k + 1;
            while (next < s->count && (s->at[next] & CALLEE)) next++;
            node = node_at(at - 1);
            if (node == 0 || (next < s->count && s->at[next] == at) || outermost(node) == outermost(node_at(s->at[0]))) continue;
        } else
#endif
        /* a return address is after its call */
        node = node_at(k == 0 ? at : at - 1);
        if (node == 0) {
            if (!in_engine) {
                in_engine = true;
                engine = n;
                since = 0;
                found[n] = NO_FRAME;
                certain[n++] = false;
            }
            continue;
        }
        bool counted = false;
        for (; node && n + 1 < MOST_FRAMES * 2; node = table_nodes[node - 1].outer) {
            uint32_t frame = table_nodes[node - 1].frame, kind = table_frames[frame].kind;
            /* and the runtime's function that olang code is inlined in */
            if (kind == HIDDEN || (kind == RUNTIME && counted)) continue;
            if (kind == RUNTIME) {
                if (!in_engine) {
                    in_engine = true;
                    engine = n;
                    since = 0;
                    certain[n++] = false;
                }
                /* the one nearest to the olang code that called it */
                found[n - 1] = frame;
                continue;
            }
            in_engine = false;
            olang = true;
            if (!counted) since++;
            counted = true;
            found[n] = frame;
            certain[n++] = true;
        }
    }
    uint32_t at = 0, last = NO_FRAME, runtime = table->frames;
    if (s->cut) at = child(at, last = frame_named("...", 3));
    for (uint32_t k = n; k-- > 0 && at != NO_FRAME;) {
        uint32_t frame = found[k];
        if (!certain[k]) {
            /* how the engine got from one olang function to the next says
             * nothing; what it does now counts */
            if (k != 0) continue;
            if (frame == NO_FRAME || !olang) frame = runtime;
        }
        if (frame == last) continue; /* recursion is one frame */
        at = child(at, last = frame);
    }
    if (at == 0) at = child(0, runtime);
    if (at == NO_FRAME) __atomic_add_fetch(&lost, s->weight, __ATOMIC_RELAXED);
    else nodes[at].self += s->weight;
}

static uint32_t draining;

/* One caller at a time: `draining` is held. */
static void drain(void) {
    uint32_t tail = ring_tail;
    while (tail != load(&ring_head)) {
        struct sample *s = &ring[tail % RING_SLOTS];
        if (load(&s->ready) != tail + 1) break;
        add(s);
        store(&ring_tail, ++tail);
    }
}

static bool hold_drain(void) {
    uint32_t no = 0;
    return __atomic_compare_exchange_n(&draining, &no, 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
}

/* ---- Linux: unwinding and timers --------------------------------------------- */

#ifdef __linux__

/* How to get from a frame to its caller, in one word: where the caller's
 * stack pointer is (CFA) and where its rbp is kept. */
enum { CFA_NONE, CFA_SP, CFA_BP, CFA_AT_BP, CFA_PLT };
enum { BP_SAME, BP_AT_CFA, BP_AT_BP };
#define RULE(cfa, bp, cfa_off, bp_off) \
    ((uint64_t)(cfa) | (uint64_t)(bp) << 3 | ((uint64_t)(cfa_off) & 0x1fffffff) << 5 | ((uint64_t)(bp_off) & 0x1fffffff) << 34)
#define RULE_CFA_OFF(r) ((int64_t)((r) << 30) >> 35)
#define RULE_BP_OFF(r) ((int64_t)((r) << 1) >> 35)

/* Rules by address. The key is stored mixed with the rule, so a slot two
 * threads write at once is seen as neither's. */
#define RULES (1u << 16)
static struct { uint64_t mixed, rule; } rules[RULES];

#define MOST_MODULES 512
static struct module { uintptr_t lo, hi; const uint8_t *index; } modules[MOST_MODULES];
static uint32_t module_count;
static unsigned long long modules_loaded;

static int see_module(struct dl_phdr_info *info, size_t size, void *seen) {
    (void)size;
    if (info->dlpi_adds == modules_loaded) return 1;
    *(unsigned long long *)seen = info->dlpi_adds;
    uintptr_t lo = UINTPTR_MAX, hi = 0, index = 0;
    for (int k = 0; k < info->dlpi_phnum; k++) {
        const ElfW(Phdr) *p = &info->dlpi_phdr[k];
        if (p->p_type == PT_LOAD && (p->p_flags & PF_X)) {
            uintptr_t start = info->dlpi_addr + p->p_vaddr;
            if (start < lo) lo = start;
            if (start + p->p_memsz > hi) hi = start + p->p_memsz;
        } else if (p->p_type == PT_GNU_EH_FRAME) {
            index = info->dlpi_addr + p->p_vaddr;
        }
    }
    if (!index || lo >= hi) return 0;
    uint32_t n = module_count;
    for (uint32_t k = 0; k < n; k++) {
        if (modules[k].lo == lo && modules[k].hi == hi) return 0;
    }
    if (n < MOST_MODULES) {
        modules[n] = (struct module){lo, hi, (const uint8_t *)index};
        store(&module_count, n + 1);
    }
    return 0;
}

static void see_modules(void) {
    unsigned long long seen = modules_loaded;
    dl_iterate_phdr(see_module, &seen);
    modules_loaded = seen;
}

/* Whether a page can be read: the kernel looks at the new mask before it
 * finds that `how` is no operation. */
static bool readable(uintptr_t at) {
    if (at < 4096 || at >> 47) return false;
    int was = errno;
    bool bad = syscall(SYS_rt_sigprocmask, ~0, at & ~(uintptr_t)7, NULL, 8) != 0 && errno == EFAULT;
    errno = was;
    return !bad;
}

static uint64_t uleb(const uint8_t **p) {
    uint64_t v = 0;
    unsigned shift = 0;
    uint8_t b;
    do {
        b = *(*p)++;
        if (shift < 64) v |= (uint64_t)(b & 0x7f) << shift;
        shift += 7;
    } while (b & 0x80);
    return v;
}

static int64_t sleb(const uint8_t **p) {
    uint64_t v = 0;
    unsigned shift = 0;
    uint8_t b;
    do {
        b = *(*p)++;
        if (shift < 64) v |= (uint64_t)(b & 0x7f) << shift;
        shift += 7;
    } while (b & 0x80);
    if ((b & 0x40) && shift < 64) v |= ~(uint64_t)0 << shift;
    return (int64_t)v;
}

static uint64_t number(const uint8_t **p, unsigned size) {
    uint64_t v = 0;
    memcpy(&v, *p, size);
    *p += size;
    return v;
}

/* A pointer as the unwind tables write it; false for a form that code
 * addresses do not have. */
static bool pointer(const uint8_t **p, uint8_t form, uintptr_t *out) {
    uintptr_t at = (uintptr_t)*p;
    uint64_t v;
    switch (form & 0x0f) {
    case 0x00: case 0x04: case 0x0c: v = number(p, 8); break;
    case 0x03: v = number(p, 4); break;
    case 0x0b: v = (uint64_t)(int64_t)(int32_t)number(p, 4); break;
    default: return false;
    }
    if ((form & 0x70) == 0x10) v += at;
    else if (form & 0xf0) return false;
    *out = v;
    return true;
}

struct row { uint8_t cfa, bp; int64_t cfa_off, bp_off; bool no_caller; };
static uint8_t cfa_register(uint64_t reg) { return reg == 7 ? CFA_SP : reg == 6 ? CFA_BP : CFA_NONE; }

/* Run unwind instructions up to `pc`, on row `r`. Registers: 6 is rbp, 7
 * rsp, 16 the return address. */
static bool run_rows(const uint8_t *p, const uint8_t *end, uintptr_t loc, uintptr_t pc, uint64_t code_align,
                     int64_t data_align, uint8_t form, struct row *r, const struct row *first) {
    struct row kept[8];
    unsigned depth = 0;
    while (p < end) {
        uint8_t op = *p++, low = op & 0x3f;
        uint64_t reg;
        int64_t off;
        switch (op >> 6) {
        case 1: /* advance_loc */
            loc += low * code_align;
            if (loc > pc) return true;
            continue;
        case 2: /* offset */
            off = (int64_t)uleb(&p) * data_align;
            if (low == 6) r->bp = BP_AT_CFA, r->bp_off = off;
            continue;
        case 3: /* restore */
            if (low == 6) r->bp = first->bp, r->bp_off = first->bp_off;
            continue;
        }
        switch (op) {
        case 0x00: break; /* nop */
        case 0x01: if (!pointer(&p, form, &loc)) return false; if (loc > pc) return true; break;
        case 0x02: loc += number(&p, 1) * code_align; if (loc > pc) return true; break;
        case 0x03: loc += number(&p, 2) * code_align; if (loc > pc) return true; break;
        case 0x04: loc += number(&p, 4) * code_align; if (loc > pc) return true; break;
        case 0x05: case 0x11: /* offset_extended, and signed */
            reg = uleb(&p);
            off = (op == 0x05 ? (int64_t)uleb(&p) : sleb(&p)) * data_align;
            if (reg == 6) r->bp = BP_AT_CFA, r->bp_off = off;
            break;
        case 0x06: if (uleb(&p) == 6) r->bp = first->bp, r->bp_off = first->bp_off; break;
        case 0x07: if (uleb(&p) == 16) r->no_caller = true; break; /* undefined */
        case 0x08: if (uleb(&p) == 6) r->bp = BP_SAME; break;
        case 0x09: uleb(&p); uleb(&p); break; /* kept in another register */
        case 0x0a: if (depth == 8) return false; kept[depth++] = *r; break;
        case 0x0b: if (depth == 0) return false; *r = kept[--depth]; break;
        case 0x0c: r->cfa = cfa_register(uleb(&p)); r->cfa_off = (int64_t)uleb(&p); break;
        case 0x12: r->cfa = cfa_register(uleb(&p)); r->cfa_off = sleb(&p) * data_align; break;
        case 0x0d: r->cfa = cfa_register(uleb(&p)); break;
        case 0x0e: r->cfa_off = (int64_t)uleb(&p); break;
        case 0x13: r->cfa_off = sleb(&p) * data_align; break;
        case 0x0f: { /* def_cfa_expression */
            uint64_t len = uleb(&p);
            const uint8_t *e = p;
            p += len;
            r->cfa = CFA_NONE;
            if (len >= 3 && e[0] == 0x76 && p[-1] == 0x06) { /* rbp + n, read */
                e++;
                r->cfa_off = sleb(&e);
                if (e == p - 1) r->cfa = CFA_AT_BP;
            } else if (len == 11 && e[0] == 0x77 && e[1] == 0x08 && e[2] == 0x80) { /* the linkers' .plt */
                r->cfa = CFA_PLT;
                r->cfa_off = e[6] - 0x30; /* a literal 0 to 15 */
            }
            break;
        }
        case 0x10: case 0x16: { /* expression, val_expression */
            reg = uleb(&p);
            uint64_t len = uleb(&p);
            const uint8_t *e = p;
            p += len;
            if (reg != 6) break;
            if (op != 0x10 || len < 2 || *e++ != 0x76) return false;
            r->bp = BP_AT_BP;
            r->bp_off = sleb(&e);
            break;
        }
        case 0x14: uleb(&p); uleb(&p); break;
        case 0x15: uleb(&p); sleb(&p); break;
        case 0x2e: uleb(&p); break;
        default: return false;
        }
    }
    return true;
}

static uint64_t find_rule(uintptr_t pc) {
    uint32_t n = load(&module_count), k = 0;
    while (k < n && !(modules[k].lo <= pc && pc < modules[k].hi)) k++;
    if (k == n) return 0;
    /* .eh_frame_hdr: a table of (function, its entry), sorted, each from
     * the header's own address. A library may have been unloaded. */
    const uint8_t *index = modules[k].index;
    if (!readable((uintptr_t)index) || index[0] != 1 || index[2] != 0x03 || index[3] != 0x3b) return 0;
    const uint8_t *p = index + 4 + ((index[1] & 0x0f) == 0x03 || (index[1] & 0x0f) == 0x0b ? 4 : 8);
    uint32_t count = (uint32_t)number(&p, 4);
    const int32_t *entries = (const int32_t *)p;
    int64_t want = (int64_t)(pc - (uintptr_t)index);
    uint32_t lo = 0, hi = count;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2;
        if (entries[2 * mid] <= want) lo = mid + 1;
        else hi = mid;
    }
    if (lo == 0) return 0;
    const uint8_t *fde = index + entries[2 * (lo - 1) + 1];
    if (!readable((uintptr_t)fde)) return 0;
    p = fde;
    uint32_t len = (uint32_t)number(&p, 4);
    if (len == 0 || len == UINT32_MAX) return 0;
    const uint8_t *fde_end = p + len, *cie_field = p;
    const uint8_t *c = cie_field - (uint32_t)number(&p, 4);
    uint32_t cie_len = (uint32_t)number(&c, 4);
    const uint8_t *cie_end = c + cie_len;
    c += 4;
    uint8_t version = *c++;
    const char *augmentation = (const char *)c;
    c += strlen(augmentation) + 1;
    uint64_t code_align = uleb(&c);
    int64_t data_align = sleb(&c);
    if (version == 1) c++;
    else uleb(&c);
    uint8_t form = 0;
    if (*augmentation == 'z') {
        uint64_t size = uleb(&c);
        const uint8_t *data = c;
        c += size;
        for (const char *a = augmentation + 1; *a; a++) {
            uintptr_t skipped;
            if (*a == 'R') form = *data++;
            else if (*a == 'L') data++;
            else if (*a == 'P') { uint8_t f = *data++; if (!pointer(&data, f & 0x7f, &skipped)) return 0; }
            else if (*a == 'S') return 0;
            else break;
        }
    } else if (*augmentation) {
        return 0;
    }
    uintptr_t start, size;
    if (!pointer(&p, form, &start) || !pointer(&p, form & 0x0f, &size)) return 0;
    if (pc < start || pc - start >= size) return 0;
    if (*augmentation == 'z') { uint64_t skip = uleb(&p); p += skip; }
    struct row row = {CFA_SP, BP_SAME, 8, 0, false}, first = row;
    if (!run_rows(c, cie_end, 0, UINTPTR_MAX, code_align, data_align, form, &row, &first)) return 0;
    first = row;
    if (!run_rows(p, fde_end, start, pc, code_align, data_align, form, &row, &first)) return 0;
    if (row.no_caller || row.cfa == CFA_NONE) return 0;
    uint64_t rule = RULE(row.cfa, row.bp, row.cfa_off, row.bp_off);
    return row.cfa_off == RULE_CFA_OFF(rule) && row.bp_off == RULE_BP_OFF(rule) ? rule : 0;
}

static uint64_t rule_at(uintptr_t pc) {
    uint32_t k = (uint32_t)((uint64_t)pc * 0x9e3779b97f4a7c15u >> 48);
    uint64_t rule = __atomic_load_n(&rules[k].rule, __ATOMIC_RELAXED);
    if ((__atomic_load_n(&rules[k].mixed, __ATOMIC_RELAXED) ^ rule) == pc) return rule;
    rule = find_rule(pc);
    __atomic_store_n(&rules[k].rule, rule, __ATOMIC_RELAXED);
    __atomic_store_n(&rules[k].mixed, pc ^ rule, __ATOMIC_RELAXED);
    return rule;
}

struct reader { uintptr_t page; };
static inline bool peek(struct reader *r, uintptr_t at, uintptr_t *out) {
    if (at & 7) return false;
    if (at >> 12 != r->page) {
        if (!readable(at)) return false;
        r->page = at >> 12;
    }
    *out = *(const uintptr_t *)at;
    return true;
}

static void walk(struct sample *s, uintptr_t pc, uintptr_t sp, uintptr_t bp) {
    struct reader stack = {0}, aside = {0};
    const struct ol_prof_node *call = ol_prof_top;
    uint32_t n = 0;
    s->at[n++] = pc;
    s->cut = 0;
    for (;;) {
        uint64_t rule = rule_at(n == 1 ? pc : pc - 1);
        uintptr_t cfa, ra, caller_bp = bp;
        switch (rule & 7) {
        case CFA_SP: cfa = sp + (uintptr_t)RULE_CFA_OFF(rule); break;
        case CFA_BP: cfa = bp + (uintptr_t)RULE_CFA_OFF(rule); break;
        case CFA_AT_BP: if (!peek(&aside, bp + (uintptr_t)RULE_CFA_OFF(rule), &cfa)) goto done; break;
        case CFA_PLT: cfa = sp + 8 + ((pc & 15) >= (uintptr_t)RULE_CFA_OFF(rule) ? 8 : 0); break;
        default: goto done;
        }
        if (cfa <= sp || !peek(&stack, cfa - 8, &ra) || ra < 4096) break;
        uint64_t kept = rule >> 3 & 3;
        if (kept && !peek(&aside, (kept == BP_AT_CFA ? cfa : bp) + (uintptr_t)RULE_BP_OFF(rule), &caller_bp)) break;
        /* a call into the engine made by this frame */
        while (call && (uintptr_t)call < cfa && (uintptr_t)call >= sp && n < MOST_FRAMES) {
            s->at[n++] = call->callee | CALLEE;
            call = call->outer;
        }
        if (n == MOST_FRAMES) {
            s->cut = 1;
            break;
        }
        s->at[n++] = pc = ra;
        sp = cfa;
        bp = caller_bp;
    }
done:
    s->count = n;
}

/* No other thread: the handler drains the ring itself. */
static bool alone;
static uint32_t in_handler;

static void on_tick(int sig, siginfo_t *info, void *context) {
    (void)sig;
    __atomic_add_fetch(&in_handler, 1, __ATOMIC_ACQ_REL);
    if (!load(&stopping) && info->si_code == SI_TIMER) {
        uint32_t weight = 1 + (info->si_overrun > 0 ? (uint32_t)info->si_overrun : 0), turn;
        struct sample *s = claim(&turn);
        if (s) {
            const greg_t *r = ((ucontext_t *)context)->uc_mcontext.gregs;
            s->weight = weight;
            walk(s, (uintptr_t)r[REG_RIP], (uintptr_t)r[REG_RSP], (uintptr_t)r[REG_RBP]);
            store(&s->ready, turn + 1);
        } else {
            __atomic_add_fetch(&lost, weight, __ATOMIC_RELAXED);
        }
        if (alone && ring_head - ring_tail >= DRAIN_EVERY_MS && hold_drain()) {
            drain();
            store(&draining, 0);
        }
    }
    __atomic_sub_fetch(&in_handler, 1, __ATOMIC_ACQ_REL);
}

#ifndef sigev_notify_thread_id
#define sigev_notify_thread_id _sigev_un._tid
#endif

static bool start_timer(timer_t *timer) {
    struct sigevent event;
    memset(&event, 0, sizeof event);
    event.sigev_notify = SIGEV_THREAD_ID;
    event.sigev_signo = SIGPROF;
    event.sigev_notify_thread_id = (int)syscall(SYS_gettid);
    if (timer_create(CLOCK_THREAD_CPUTIME_ID, &event, timer) != 0) return false;
    struct itimerspec every = {{0, INTERVAL_US * 1000}, {0, INTERVAL_US * 1000}};
    return timer_settime(*timer, 0, &every, NULL) == 0;
}

/* Threads the program makes: the link sends its calls of pthread_create
 * here (--wrap), so each has a timer from its start to its end. */
struct start { void *(*body)(void *); void *argument; };
static void end_timer(void *timer) { timer_delete(*(timer_t *)timer); }
static void *run_thread(void *given) {
    struct start start = *(struct start *)given;
    free(given);
    timer_t timer;
    void *result;
    if (load(&stopping) || !start_timer(&timer)) return start.body(start.argument);
    pthread_cleanup_push(end_timer, &timer);
    result = start.body(start.argument);
    pthread_cleanup_pop(1);
    return result;
}
extern int __real_pthread_create(pthread_t *, const pthread_attr_t *, void *(*)(void *), void *);
int __wrap_pthread_create(pthread_t *thread, const pthread_attr_t *attr, void *(*body)(void *), void *argument) {
    struct start *start = table ? malloc(sizeof *start) : NULL;
    if (!start) return __real_pthread_create(thread, attr, body, argument);
    *start = (struct start){body, argument};
    int failed = __real_pthread_create(thread, attr, run_thread, start);
    if (failed) free(start);
    return failed;
}

static void *drain_now_and_then(void *unused) {
    (void)unused;
    pthread_setname_np(pthread_self(), "olang-profiler");
    struct timespec pause = {0, DRAIN_EVERY_MS * 1000000};
    for (unsigned turn = 1; !load(&stopping); turn++) {
        nanosleep(&pause, NULL);
        if (turn % 10 == 0) see_modules();
        if (!hold_drain()) continue;
        drain();
        store(&draining, 0);
    }
    return NULL;
}

/* The table is a section of the program's own file. */
static bool find_table(void) {
    int fd = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    struct stat st;
    const uint8_t *file = fstat(fd, &st) == 0 ? mmap(NULL, (size_t)st.st_size, PROT_READ, MAP_PRIVATE, fd, 0) : MAP_FAILED;
    close(fd);
    if (file == MAP_FAILED) return false;
    const Elf64_Ehdr *head = (const void *)file;
    const Elf64_Shdr *sections = (const void *)(file + head->e_shoff);
    const char *section_names = (const char *)file + sections[head->e_shstrndx].sh_offset;
    for (unsigned k = 0; k < head->e_shnum; k++) {
        if (strcmp(section_names + sections[k].sh_name, ".olang_profile") == 0)
            return use_table(file + sections[k].sh_offset, sections[k].sh_size);
    }
    return false;
}

static int see_base(struct dl_phdr_info *info, size_t size, void *unused) {
    (void)size, (void)unused;
    image_base = info->dlpi_addr; /* the program comes first */
    return 1;
}

static bool start_sampling(void) {
    dl_iterate_phdr(see_base, NULL);
    see_modules();
    struct sigaction action;
    memset(&action, 0, sizeof action);
    action.sa_sigaction = on_tick;
    action.sa_flags = SA_SIGINFO | SA_RESTART | SA_ONSTACK;
    sigfillset(&action.sa_mask);
    sigaction(SIGPROF, &action, NULL);
    alone = !table->boxed;
    if (!alone) {
        /* the helper takes none of the program's signals */
        sigset_t all, was;
        pthread_t helper;
        sigfillset(&all);
        pthread_sigmask(SIG_SETMASK, &all, &was);
        bool made = __real_pthread_create(&helper, NULL, drain_now_and_then, NULL) == 0;
        pthread_sigmask(SIG_SETMASK, &was, NULL);
        if (!made) return false;
        pthread_detach(helper);
    }
    timer_t timer;
    return start_timer(&timer);
}

/* The handlers at work are done in microseconds. */
static void wait_for_handlers(void) {
    struct timespec pause = {0, 100000};
    for (int k = 0; k < 1000 && load(&in_handler); k++) nanosleep(&pause, NULL);
}

static bool program_path(char *out, size_t size) {
    ssize_t n = readlink("/proc/self/exe", out, size - 1);
    if (n <= 0) return false;
    out[n] = 0;
    return true;
}

#else

/* ---- macOS: a sampling thread --------------------------------------------------- */

/* Where each thread keeps `ol_prof_top`. A thread that ended leaves its
 * line behind; what is read through one is checked against the stack. */
#define MOST_THREADS 4096u
static struct { uint32_t thread; struct ol_prof_node *volatile *top; } thread_tops[MOST_THREADS];
static uint32_t thread_top_count;

void ol_prof_see_thread(void) {
    uint32_t thread = pthread_mach_thread_np(pthread_self());
    uint32_t n = load(&thread_top_count);
    for (uint32_t k = 0; k < n && k < MOST_THREADS; k++) {
        if (load(&thread_tops[k].thread) == thread) {
            store(&thread_tops[k].top, &ol_prof_top);
            return;
        }
    }
    uint32_t k = __atomic_fetch_add(&thread_top_count, 1, __ATOMIC_ACQ_REL);
    if (k >= MOST_THREADS) return;
    store(&thread_tops[k].top, &ol_prof_top);
    store(&thread_tops[k].thread, thread);
}

/* Memory of a suspended thread, a page of it at a time, copied by the
 * kernel: a wrong address is an error and no crash. */
#define COPIED ((uintptr_t)16384)
struct reader { uintptr_t page; uint8_t *copy; };
static bool peek(struct reader *r, uintptr_t at, uintptr_t *out) {
    if (at & 7 || at < COPIED) return false;
    if (at / COPIED != r->page) {
        mach_vm_size_t got = 0;
        r->page = 0;
        if (mach_vm_read_overwrite(mach_task_self(), at / COPIED * COPIED, COPIED, (mach_vm_address_t)(uintptr_t)r->copy, &got) != KERN_SUCCESS
            || got != COPIED)
            return false;
        r->page = at / COPIED;
    }
    memcpy(out, r->copy + at % COPIED, sizeof *out);
    return true;
}

/* An address without the signature system libraries put in it. */
#define PLAIN(a) ((a) & 0x00007fffffffffffu)

static void walk(struct sample *s, thread_act_t thread, const arm_thread_state64_t *r) {
    static uint8_t copies[2][COPIED] __attribute__((aligned(16384)));
    struct reader stack = {0, copies[0]}, aside = {0, copies[1]};
    uintptr_t call = 0, outer = 0, callee = 0;
    for (uint32_t k = 0, all = load(&thread_top_count); k < all && k < MOST_THREADS; k++) {
        if (load(&thread_tops[k].thread) != thread) continue;
        if (!peek(&aside, (uintptr_t)load(&thread_tops[k].top), &call)) call = 0;
        break;
    }
    uintptr_t sp = PLAIN((uintptr_t)arm_thread_state64_get_sp(*r)), fp = PLAIN((uintptr_t)arm_thread_state64_get_fp(*r));
    uint32_t n = 0;
    s->cut = 0;
    s->at[n++] = PLAIN((uintptr_t)arm_thread_state64_get_pc(*r));
    s->at[n++] = PLAIN((uintptr_t)arm_thread_state64_get_lr(*r)) | LINK;
    while (fp >= sp) {
        uintptr_t next, ra;
        if (!peek(&stack, fp, &next) || !peek(&stack, fp + 8, &ra)) break;
        /* a call into the engine made by this frame, whose locals are from
         * its stack pointer up to its caller's */
        next = PLAIN(next);
        while (call >= sp && call < (next > fp ? next : fp) && n < MOST_FRAMES && peek(&aside, call, &outer) && peek(&aside, call + 8, &callee)) {
            s->at[n++] = callee | CALLEE;
            call = outer;
        }
        ra = PLAIN(ra);
        if (ra < COPIED) break;
        if (n == MOST_FRAMES) {
            s->cut = 1;
            break;
        }
        s->at[n++] = ra;
        if (next <= fp) break;
        sp = fp + 16;
        fp = next;
    }
    s->count = n;
}

static uint64_t ticks;

static void sample_threads(thread_act_t self) {
    thread_act_array_t threads;
    mach_msg_type_number_t count;
    if (task_threads(mach_task_self(), &threads, &count) != KERN_SUCCESS) return;
    ticks++;
    for (mach_msg_type_number_t k = 0; k < count; k++) {
        thread_basic_info_data_t info;
        mach_msg_type_number_t size = THREAD_BASIC_INFO_COUNT;
        if (threads[k] != self && thread_info(threads[k], THREAD_BASIC_INFO, (thread_info_t)&info, &size) == KERN_SUCCESS
            && info.run_state == TH_STATE_RUNNING) {
            uint32_t turn;
            struct sample *s = claim(&turn);
            if (s) {
                s->count = s->weight = s->cut = 0;
                if (thread_suspend(threads[k]) == KERN_SUCCESS) {
                    arm_thread_state64_t state;
                    size = ARM_THREAD_STATE64_COUNT;
                    if (thread_get_state(threads[k], ARM_THREAD_STATE64, (thread_state_t)&state, &size) == KERN_SUCCESS) {
                        walk(s, threads[k], &state);
                        s->weight = 1;
                    }
                    thread_resume(threads[k]);
                }
                store(&s->ready, turn + 1);
            } else {
                lost++;
            }
        }
        mach_port_deallocate(mach_task_self(), threads[k]);
    }
    mach_vm_deallocate(mach_task_self(), (mach_vm_address_t)(uintptr_t)threads, count * sizeof *threads);
}

static void *sample_now_and_then(void *unused) {
    (void)unused;
    pthread_setname_np("olang-profiler");
    thread_act_t self = pthread_mach_thread_np(pthread_self());
    struct timespec pause = {0, INTERVAL_US * 1000};
    while (!load(&stopping)) {
        nanosleep(&pause, NULL);
        if (!hold_drain()) continue;
        sample_threads(self);
        drain();
        store(&draining, 0);
    }
    return NULL;
}

static bool find_table(void) {
    unsigned long size = 0;
    const uint8_t *at = getsectiondata(&_mh_execute_header, "__OLPROF", "__table", &size);
    return at && use_table(at, size);
}

static bool start_sampling(void) {
    image_base = (uintptr_t)&_mh_execute_header;
    sigset_t all, was;
    pthread_t helper;
    sigfillset(&all);
    pthread_sigmask(SIG_SETMASK, &all, &was);
    bool made = pthread_create(&helper, NULL, sample_now_and_then, NULL) == 0;
    pthread_sigmask(SIG_SETMASK, &was, NULL);
    if (made) pthread_detach(helper);
    return made;
}

static void wait_for_handlers(void) {}

static bool program_path(char *out, size_t size) {
    uint32_t room = (uint32_t)size;
    return _NSGetExecutablePath(out, &room) == 0;
}

#endif

/* ---- the document ------------------------------------------------------------------ */

static char out_path[4096], out_partial[4096 + 32];
static pid_t profiled;
static struct timespec began;

static int out_fd;
static char out_buffer[1 << 16];
static size_t out_len;
static bool out_bad;

static void flush(void) {
    for (size_t at = 0; at < out_len && !out_bad;) {
        ssize_t n = write(out_fd, out_buffer + at, out_len - at);
        if (n > 0) at += (size_t)n;
        else if (n == 0 || errno != EINTR) out_bad = true;
    }
    out_len = 0;
}
static void put_byte(char c) {
    if (out_len == sizeof out_buffer) flush();
    out_buffer[out_len++] = c;
}
static void put(const char *text) { while (*text) put_byte(*text++); }
static void put_number(uint64_t n) {
    char digits[20];
    int k = 0;
    do digits[k++] = (char)('0' + n % 10); while (n /= 10);
    while (k) put_byte(digits[--k]);
}
static void put_text(const char *text, size_t len) {
    static const char hex[] = "0123456789abcdef";
    for (size_t k = 0; k < len; k++) {
        uint8_t c = (uint8_t)text[k];
        if (c == '"' || c == '\\') { put_byte('\\'); put_byte((char)c); }
        else if (c < 32) { put("\\u00"); put_byte(hex[c >> 4]); put_byte(hex[c & 15]); }
        else put_byte((char)c);
    }
}
static void put_string(const char *text) { put_byte('"'); put_text(text, strlen(text)); put_byte('"'); }
static void put_field(const char *name, uint64_t n) { put(",\""); put(name); put("\":"); put_number(n); }
/* microseconds, as milliseconds */
static void put_ms(const char *name, uint64_t us) {
    put_field(name, us / 1000);
    put_byte('.');
    put_byte((char)('0' + us / 100 % 10));
    put_byte((char)('0' + us / 10 % 10));
    put_byte((char)('0' + us % 10));
}

static const char *frame_name(uint32_t frame, size_t *len) {
    if (frame >= table->frames) {
        *len = names[frame - table->frames].len;
        return names[frame - table->frames].text;
    }
    const char *name = table_strings + table_frames[frame].name;
    *len = strlen(name);
    return name;
}

/* `order` sorted by what it numbers, the most first (a heap). */
static void sift(uint32_t *order, uint32_t at, uint32_t size, const uint64_t *by) {
    for (uint32_t c; (c = 2 * at + 1) < size; at = c) {
        if (c + 1 < size && by[order[c + 1]] < by[order[c]]) c++;
        if (by[order[at]] <= by[order[c]]) break;
        uint32_t t = order[at];
        order[at] = order[c];
        order[c] = t;
    }
}
static void most_first(uint32_t *order, uint32_t n, const uint64_t *by) {
    for (uint32_t k = n / 2; k-- > 0;) sift(order, k, n, by);
    for (uint32_t size = n; size > 1;) {
        uint32_t t = order[0];
        order[0] = order[--size];
        order[size] = t;
        sift(order, 0, size, by);
    }
}

static void put_tiers(uint64_t native, uint64_t builtin) {
    put("\"tiers\":{\"interpreter\":0,\"bytecode\":0,\"native\":");
    put_number(native);
    put(",\"builtin\":");
    put_number(builtin);
    put("}");
}

static void write_document(uint64_t elapsed_us) {
    uint32_t frames = table->frames + name_count;
    /* for each frame: its number in the document plus 1, the samples in it
     * and under it, the last stack it was counted in */
    uint32_t *shown = reserve(frames * sizeof *shown), *order = reserve(frames * sizeof *order);
    uint64_t *self = reserve(frames * sizeof *self), *total = reserve(frames * sizeof *total);
    uint32_t *seen = reserve(frames * sizeof *seen);
    uint64_t *weights = reserve(node_count * sizeof *weights), *rank = reserve(frames * sizeof *rank);
    uint32_t *stacks = reserve(node_count * sizeof *stacks);
    if (!shown || !order || !self || !total || !seen || !weights || !rank || !stacks) {
        out_bad = true;
        return;
    }
    uint32_t shown_count = 0, stack_count = 0;
    uint64_t by_kind[4] = {0}, samples = 0;
    for (uint32_t k = 1; k < node_count; k++) {
        weights[k] = nodes[k].self;
        if (!nodes[k].self) continue;
        stacks[stack_count++] = k;
        samples += nodes[k].self;
        by_kind[kind_of(nodes[k].frame)] += nodes[k].self;
        self[nodes[k].frame] += nodes[k].self;
        for (uint32_t at = k; at; at = nodes[at].outer) {
            uint32_t frame = nodes[at].frame;
            if (seen[frame] == k) continue;
            seen[frame] = k;
            total[frame] += nodes[k].self;
            if (!shown[frame]) {
                order[shown_count] = frame;
                shown[frame] = ++shown_count;
            }
        }
    }
    most_first(stacks, stack_count, weights);
    uint64_t interval = INTERVAL_US, tick_count = samples;
#ifdef __APPLE__
    /* a sample is of the clock's time */
    tick_count = ticks;
    if (ticks) interval = elapsed_us / ticks;
#endif
    put("{\"format\":1,\"kind\":\"profile\",\"olang\":");
    put_string(table_strings + table->version);
    put(",\"file\":");
    put_string(table_strings + table->program);
    put_field("pid", (uint64_t)profiled);
    put_field("interval_us", INTERVAL_US);
    put_ms("elapsed_ms", elapsed_us);
    put_ms("wall_ms", elapsed_us);
    put_ms("ms_per_sample", interval);
    put_field("ticks", tick_count);
    put(",\"idle\":0,\"blocked\":0,\"worker_samples\":0");
    put_field("lost", lost);
    put_field("samples", samples);
    put(",");
    put_tiers(by_kind[TYPED] + by_kind[BOXED], by_kind[RUNTIME]);
    put(",\"compiled\":{\"typed\":");
    put_number(by_kind[TYPED]);
    put_field("boxed", by_kind[BOXED]);
    put("},\"frames\":[");
    for (uint32_t k = 0; k < shown_count; k++) {
        uint32_t frame = order[k], kind = kind_of(frame);
        size_t len;
        const char *name = frame_name(frame, &len);
        put(k ? ",{\"name\":\"" : "{\"name\":\"");
        put_text(name, len);
        if (kind == RUNTIME) {
            put("\",\"file\":null,\"line\":null,\"lambda\":false,\"builtin\":true,\"compiled\":null}");
            continue;
        }
        put("\",\"file\":");
        put_string(table_strings + table_frames[frame].file);
        put_field("line", table_frames[frame].line);
        put(name[0] == '<' ? ",\"lambda\":true" : ",\"lambda\":false");
        put(",\"builtin\":false,\"compiled\":");
        put(kind == TYPED ? "\"typed\"}" : "\"boxed\"}");
    }
    put("],\"stacks\":[");
    static uint32_t path[MOST_FRAMES * 2 + 4];
    for (uint32_t k = 0; k < stack_count; k++) {
        uint32_t depth = 0;
        for (uint32_t at = stacks[k]; at; at = nodes[at].outer) path[depth++] = nodes[at].frame;
        put(k ? ",{\"f\":[" : "{\"f\":[");
        for (uint32_t i = depth; i-- > 0;) {
            put_number(shown[path[i]] - 1);
            if (i) put_byte(',');
        }
        put("],\"t\":[");
        for (uint32_t i = depth; i-- > 0;) {
            put_byte(kind_of(path[i]) == RUNTIME ? '3' : '2');
            if (i) put_byte(',');
        }
        put("]");
        put_field("n", nodes[stacks[k]].self);
        put("}");
    }
    put("],\"functions\":[");
    /* by samples of their own, then by all */
    for (uint32_t k = 0; k < shown_count; k++) rank[order[k]] = self[order[k]] << 32 | (total[order[k]] & UINT32_MAX);
    most_first(order, shown_count, rank);
    for (uint32_t k = 0; k < shown_count; k++) {
        uint32_t frame = order[k];
        bool runtime = kind_of(frame) == RUNTIME;
        put(k ? ",{\"frame\":" : "{\"frame\":");
        put_number(shown[frame] - 1);
        put_field("self", self[frame]);
        put_field("total", total[frame]);
        put_ms("self_ms", self[frame] * interval);
        put_ms("total_ms", total[frame] * interval);
        put(",");
        put_tiers(runtime ? 0 : self[frame], runtime ? self[frame] : 0);
        put(",\"tier\":");
        put(!self[frame] ? "null" : runtime ? "\"builtin\"" : "\"native\"");
        put(",\"alloc_b\":null,\"allocs_n\":null}");
    }
    put("],\"folded\":\"");
    for (uint32_t k = 0; k < stack_count; k++) {
        uint32_t depth = 0;
        for (uint32_t at = stacks[k]; at; at = nodes[at].outer) path[depth++] = nodes[at].frame;
        for (uint32_t i = depth; i-- > 0;) {
            size_t len;
            const char *name = frame_name(path[i], &len);
            put_text(name, len);
            put_byte(i ? ';' : ' ');
        }
        put_number(nodes[stacks[k]].self);
        put("\\n");
    }
    put("\"}\n");
}

/* Stop sampling and write the profile, once. Called as the program exits,
 * or from a signal that ends it: system calls only. */
static void finish(void) {
    uint32_t no = 0;
    if (getpid() != profiled || !__atomic_compare_exchange_n(&stopping, &no, 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) return;
    struct timespec now, pause = {0, 100000};
    clock_gettime(CLOCK_MONOTONIC, &now);
    uint64_t elapsed_us = (uint64_t)((int64_t)(now.tv_sec - began.tv_sec) * 1000000 + (now.tv_nsec - began.tv_nsec) / 1000);
    wait_for_handlers();
    bool held = false;
    for (int k = 0; k < 20000 && !(held = hold_drain()); k++) nanosleep(&pause, NULL);
    if (!held) return;
    drain();
    out_fd = open(out_partial, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (out_fd >= 0) {
        write_document(elapsed_us);
        flush();
        close(out_fd);
        if (!out_bad && rename(out_partial, out_path) == 0) return;
        unlink(out_partial);
    }
    static const char message[] = "olang: the profile could not be written to ";
    if (write(2, message, sizeof message - 1) < 0 || write(2, out_path, strlen(out_path)) < 0 || write(2, "\n", 1) < 0) return;
}

/* Ctrl-C and the like, where the program has nothing of its own for them. */
static void on_end(int sig) {
    finish();
    signal(sig, SIG_DFL);
    raise(sig);
}

__attribute__((constructor)) static void start(void) {
    static const char missing[] = "olang: no profile: this binary has lost its table of functions\n";
    if (!find_table()) {
        if (write(2, missing, sizeof missing - 1) < 0) return;
        return;
    }
    frame_named("<runtime>", 9); /* the first */
    const char *asked = getenv("OLANG_PROFILE_OUT");
    if (asked && *asked) {
        /* from the folder the program starts in */
        if (*asked != '/' && getcwd(out_path, sizeof out_path / 2)) strcat(out_path, "/");
        strncat(out_path, asked, sizeof out_path - strlen(out_path) - 1);
    } else if (program_path(out_path, sizeof out_path - 16)) {
        strcat(out_path, ".profile.json");
    }
    strcpy(out_partial, out_path);
    strcat(out_partial, ".part");
    ring = reserve(RING_SLOTS * sizeof *ring);
    nodes = reserve(MOST_NODES * sizeof *nodes);
    node_index = reserve(MOST_NODES * 2 * sizeof *node_index);
    sites = reserve(MOST_SITES * sizeof *sites);
    profiled = getpid();
    clock_gettime(CLOCK_MONOTONIC, &began);
    if (!ring || !nodes || !node_index || !sites || !start_sampling()) {
        store(&stopping, 1);
        return;
    }
    static const int ends[] = {SIGINT, SIGTERM, SIGHUP};
    for (unsigned k = 0; k < sizeof ends / sizeof *ends; k++) {
        struct sigaction was, action;
        memset(&action, 0, sizeof action);
        action.sa_handler = on_end;
        sigfillset(&action.sa_mask);
        sigdelset(&action.sa_mask, ends[k]);
        if (sigaction(ends[k], NULL, &was) == 0 && was.sa_handler == SIG_DFL) sigaction(ends[k], &action, NULL);
    }
    atexit(finish);
}
