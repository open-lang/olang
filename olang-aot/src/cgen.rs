//! C from the typed program.
//!
//! Every value is unboxed: an Int is an `int64_t`, a Float a `double`, a
//! Bool a `bool`, a String or List a counted pointer. Each function
//! instance becomes one C function specialized to its argument kinds, and
//! the system C compiler (clang on macOS, which is LLVM) does the
//! optimizing: inlining, register allocation, vectorizing where olang's
//! checked semantics allow it.
//!
//! Ownership: every variable owns one count of the heap value it holds.
//! An expression's value is either owned (a fresh count the consumer must
//! store or drop) or borrowed (a variable's, valid while the variable is
//! unchanged); `V::owned` says which. Parameters are borrowed from the
//! caller for the whole call, which olang's immutable parameters make
//! sound, so a call costs no count traffic.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::path::Path;

use crate::debug::{Debug, function_mark, line_mark};
use crate::infer::{Case, Inst, MAIN, Ty, Typed, dyn_class, dyn_tag, fits};
use crate::ir::*;

mod regions;
use regions::Loop;

pub(crate) const RUNTIME: &str = include_str!("rt/olang_rt.h");

/// The program's C. With `lines`, the source file's whole path, the C
/// has olang's lines and names (debug.rs).
pub fn emit(p: &Program, t: &Typed, file: &str, lines: Option<&Path>) -> String {
    // The instances the program reaches from its top level.
    let mut reach = BTreeSet::new();
    let mut stack = vec![MAIN];
    while let Some(i) = stack.pop() {
        if reach.insert(i) {
            stack.extend(t.insts[i].calls.values().copied());
        }
    }
    let mut g = Gen {
        p,
        t,
        lits: String::new(),
        lit_ids: HashMap::new(),
        helpers: String::new(),
        helper_ids: HashMap::new(),
        shapes: HashMap::new(),
        unit_variants: BTreeSet::new(),
        own_param: vec![None; t.insts.len()],
        own_marks: HashMap::new(),
        hand_over: true,
        island: false,
        reuse_first: HashMap::new(),
        own_wanted: BTreeSet::new(),
    };
    owned_accumulators(&mut g, &reach);
    let mut protos = String::new();
    let mut bodies = String::new();
    for &i in &reach {
        if i == MAIN {
            continue;
        }
        let sig = g.signature(i);
        let _ = writeln!(protos, "static {sig};");
        bodies.push_str(&g.function(i));
    }
    let main = g.function(MAIN);
    // The variants that own their first argument, for the calls that
    // hand an element over (`xs[i] = f(xs[i], ..)`); one may ask for more.
    let mut owning_done = BTreeSet::new();
    loop {
        let next: Vec<usize> = g.own_wanted.difference(&owning_done).copied().collect();
        if next.is_empty() {
            break;
        }
        for i in next {
            owning_done.insert(i);
            let sig = g.signature_named(i, &g.fname_owning(i));
            let _ = writeln!(protos, "static {sig};");
            bodies.push_str(&g.function_variant(i, true));
        }
    }
    let debug = g.debug(lines, &reach);
    let mut out = String::new();
    let _ = writeln!(out, "#define OL_FILE {}", c_string(file));
    out.push_str(RUNTIME);
    out.push_str("\n/* ---- the program ---- */\n\n");
    for (k, f) in p.files.iter().enumerate().skip(1) {
        let name = c_string(&format!("<lambda> ({})", f.display));
        let _ = writeln!(
            out,
            "__attribute__((unused)) static const struct ol_fn ol_fn_inline_f{k}[2] = {{{{{name}, false}}, {{{name}, true}}}};"
        );
    }
    let mut globals = String::new();
    for (i, ty) in t.globals.iter().enumerate() {
        let _ = writeln!(
            globals,
            "static {} g{}; /* {} */",
            cty(ty),
            i,
            sanitize_comment(&p.globals[i])
        );
    }
    out.push_str(&debug.text(globals));
    out.push_str(&g.lits);
    out.push_str(&g.helpers);
    out.push_str(&debug.text(protos));
    out.push('\n');
    out.push_str(&debug.functions(&(bodies + &main)));
    out.push_str(&debug.not_olang());
    out.push_str("int main(void) { return ol_on_own_stack(ol_program); }\n");
    out.push_str(&dyn_tag_names(t));
    out
}

/// The call expressions of an island's seeds (`if seed => { f(..) }` at
/// the top level), in order.
pub fn seed_calls(p: &Program) -> Vec<usize> {
    let Some(seed) = p.globals.iter().position(|g| g == "__aot_island_seed") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let K::Block(items) = &p.main.body.kind else {
        return out;
    };
    for e in items {
        let K::If { cond, then, .. } = &e.kind else {
            continue;
        };
        if !matches!(&cond.kind, K::Read(Place::Global(g)) if *g == seed) {
            continue;
        }
        let mut call = &**then;
        while let K::Block(inner) = &call.kind {
            match inner.first() {
                Some(first) => call = first,
                None => break,
            }
        }
        if let K::Call(..) = &call.kind {
            out.push(call.id);
        }
    }
    out
}

/// An island's translation unit: the typed program without a `main`, its
/// top level run once before the first entry, and for each entry
/// (`symbol`, instance, parameter kinds) a C function that takes the
/// boxed argument words and answers 1 with the result in `*out` (0 with
/// an error raised), or 0 when the arguments are not of its kinds.
pub fn emit_island(
    p: &Program,
    t: &Typed,
    file: &str,
    tag: usize,
    entries: &[(String, usize, Vec<Ty>)],
    lines: Option<&Path>,
) -> String {
    let mut reach = BTreeSet::new();
    let mut stack = vec![MAIN];
    while let Some(i) = stack.pop() {
        if reach.insert(i) {
            stack.extend(t.insts[i].calls.values().copied());
        }
    }
    let mut g = Gen {
        p,
        t,
        lits: String::new(),
        lit_ids: HashMap::new(),
        helpers: String::new(),
        helper_ids: HashMap::new(),
        shapes: HashMap::new(),
        unit_variants: BTreeSet::new(),
        own_param: vec![None; t.insts.len()],
        own_marks: HashMap::new(),
        // An island's error unwinds by longjmp; an element handed over
        // would be out of its list then, so islands keep plain calls.
        hand_over: false,
        island: true,
        reuse_first: HashMap::new(),
        own_wanted: BTreeSet::new(),
    };
    owned_accumulators(&mut g, &reach);
    let mut protos = String::new();
    let mut bodies = String::new();
    for &i in &reach {
        if i == MAIN {
            continue;
        }
        let sig = g.signature(i);
        let _ = writeln!(protos, "static {sig};");
        bodies.push_str(&g.function(i));
    }
    let main = g.function(MAIN).replacen(
        "static int ol_program(void) {",
        &format!("static int oli{tag}_init(void) {{"),
        1,
    );
    let debug = g.debug(lines, &reach);
    let mut out = debug.not_olang();
    out.push_str("#define OL_ISLAND 1\n");
    let _ = writeln!(out, "#define OL_FILE {}", c_string(file));
    out.push_str(RUNTIME);
    out.push_str("\n#include <pthread.h>\ntypedef uintptr_t olv;\n");
    out.push_str("extern void *olr_typed_list(olv, int);\nextern int olr_float_of(olv, double *);\nextern olv olr_int(int64_t);\nextern olv olr_float(double);\nextern olv olr_from_typed_list(void *, int);\nextern void olr_island_fail(const char *, const char *);\nextern void olr_note_frame(const char *, int32_t, int);\nextern void olr_typed_line(uint32_t);\n");
    let _ = writeln!(
        out,
        "static pthread_mutex_t oli{tag}_lock = PTHREAD_MUTEX_INITIALIZER;\nstatic int oli{tag}_ready;\n"
    );
    let mut globals = String::new();
    for (i, ty) in t.globals.iter().enumerate() {
        let _ = writeln!(
            globals,
            "static {} g{}; /* {} */",
            cty(ty),
            i,
            sanitize_comment(&p.globals[i])
        );
    }
    out.push_str(&debug.text(globals));
    out.push_str(&g.lits);
    out.push_str(&g.helpers);
    out.push_str(&debug.text(protos));
    out.push('\n');
    out.push_str(&debug.functions(&(bodies + &main)));
    out.push_str(&debug.not_olang());
    out.push_str(&dyn_tag_names(t));
    for (symbol, inst, kinds) in entries {
        let fname = g.fname(*inst);
        let ret = &t.insts[*inst].ret;
        let mut w = String::new();
        // `dep` is the boxed caller's call depth (its own frame's): the
        // typed code counts on from there, as one call stack.
        // An error's line goes to `*line` (0: the caller's statement).
        let _ = writeln!(
            w,
            "int {symbol}(const olv *a, olv *out, int32_t dep, uint32_t *line) {{"
        );
        let mut args = Vec::new();
        let mut lists = Vec::new();
        // scalars first: a mismatch costs no list's check
        for (j, k) in kinds.iter().enumerate() {
            match k {
                Ty::Int => {
                    let _ = writeln!(
                        w,
                        "    if (!(a[{j}] & 1)) return 0;\n    int64_t p{j} = (int64_t)a[{j}] >> 1;"
                    );
                }
                Ty::Float => {
                    let _ = writeln!(
                        w,
                        "    double p{j};\n    if (!olr_float_of(a[{j}], &p{j})) return 0;"
                    );
                }
                _ => {}
            }
            args.push(format!("p{j}"));
        }
        for (j, k) in kinds.iter().enumerate() {
            if let Ty::List(e) = k {
                let ek = if **e == Ty::Float { 1 } else { 0 };
                let _ = writeln!(
                    w,
                    "    ol_list *p{j} = (ol_list *)olr_typed_list(a[{j}], {ek});"
                );
                let _ = writeln!(
                    w,
                    "    if (!p{j}) {{ {} return 0; }}",
                    lists
                        .iter()
                        .map(|l| format!("ol_release({l});"))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                lists.push(format!("p{j}"));
            }
        }
        if let Some(k) = g.own_param[*inst]
            && k < args.len()
        {
            args[k] = format!("ol_retain({})", args[k]);
        }
        let release: String = lists.iter().map(|l| format!("ol_release({l}); ")).collect();
        let _ = writeln!(w, "    pthread_mutex_lock(&oli{tag}_lock);");
        let _ = writeln!(
            w,
            "    jmp_buf jb;\n    if (setjmp(jb)) {{\n        ol_island_jmp = 0;\n        ol_tr_sweep();\n        pthread_mutex_unlock(&oli{tag}_lock);\n        {release}\n        olr_island_fail(ol_island_kind, ol_island_msg);\n        *line = ol_island_line;\n        for (uint32_t k = ol_island_frames; k-- > (uint32_t)dep;) {{\n            char nm[512];\n            snprintf(nm, sizeof nm, \"%s (%s)\", ol_frames[k]->name, OL_FILE);\n            olr_typed_line(ol_island_line_at(k));\n            olr_note_frame(nm, (int32_t)k + 1, ol_frames[k]->located);\n        }}\n        olr_typed_line(ol_island_frames > (uint32_t)dep ? ol_island_line_at((uint32_t)dep - 1) : 0);\n        *out = 0;\n        return 1;\n    }}\n    ol_island_jmp = &jb;"
        );
        let _ = writeln!(
            w,
            "    if (!oli{tag}_ready) {{ oli{tag}_ready = 1; oli{tag}_init(); }}"
        );
        let _ = writeln!(
            w,
            "    ol_island_base = (uint32_t)(dep - 1);\n    ol_site[dep - 1] = 0;"
        );
        let _ = writeln!(w, "    ol_tr_on = 1;");
        let _ = writeln!(
            w,
            "    {} r = {fname}(dep - 1{}{});",
            cty(ret),
            if args.is_empty() { "" } else { ", " },
            args.join(", ")
        );
        let _ = writeln!(w, "    ol_tr_end();");
        let _ = writeln!(w, "    ol_island_jmp = 0;");
        let conv = match ret {
            Ty::Int => "olr_int(r)".to_string(),
            Ty::Float => "olr_float(r)".to_string(),
            Ty::Bool => "(r ? (olv)6 : (olv)4)".to_string(),
            Ty::Unit => "(olv)2".to_string(),
            Ty::List(e) => format!(
                "olr_from_typed_list(r, {})",
                if **e == Ty::Float { 1 } else { 0 }
            ),
            // a value of several kinds: the boxed word of the one it is
            Ty::Dyn(ms) => {
                let mut c = "(olv)2".to_string();
                for m in ms.iter().rev() {
                    let one = match m {
                        Ty::Int => "olr_int(r->f[0].i)".to_string(),
                        Ty::Float => "olr_float(r->f[0].f)".to_string(),
                        Ty::Bool => "(r->f[0].i ? (olv)6 : (olv)4)".to_string(),
                        Ty::List(e) => format!(
                            "olr_from_typed_list(ol_retain(r->f[0].p), {})",
                            if **e == Ty::Float { 1 } else { 0 }
                        ),
                        _ => continue,
                    };
                    c = format!(
                        "(ol_dyn_class(r) == {} ? {one} : {c})",
                        dyn_tag(m).unwrap_or(0)
                    );
                }
                c
            }
            _ => "(olv)2".to_string(),
        };
        let _ = writeln!(w, "    *out = {conv};");
        if let Ty::Dyn(_) = ret {
            let _ = writeln!(w, "    ol_release(r);");
        }
        let _ = writeln!(
            w,
            "    pthread_mutex_unlock(&oli{tag}_lock);\n    {release}\n    return 1;\n}}\n"
        );
        out.push_str(&debug.text(w));
    }
    out
}

pub fn cty(t: &Ty) -> &'static str {
    match t {
        Ty::Int | Ty::Bit | Ty::Unit | Ty::Bot => "int64_t",
        Ty::Float => "double",
        Ty::Bool => "bool",
        Ty::Str => "ol_str *",
        Ty::List(_) => "ol_list *",
        Ty::Map(_) => "ol_map *",
        Ty::Rec(_)
        | Ty::Sum(_)
        | Ty::Tuple(_)
        | Ty::Res(..)
        | Ty::Struct(..)
        | Ty::Enum(..)
        | Ty::Fun(..)
        | Ty::Dyn(_) => "ol_rec *",
        // `()` is NULL for a heap kind; a scalar carries a flag.
        Ty::Opt(v) if v.is_heap() => cty(v),
        Ty::Opt(_) => "ol_opt",
    }
}

fn zero(t: &Ty) -> &'static str {
    if t.is_heap() {
        "NULL"
    } else if matches!(t, Ty::Opt(_)) {
        "((ol_opt){0})"
    } else {
        "0"
    }
}

/// An `Opt` value's presence test and its value, as C expressions.
fn opt_parts(v: &Ty, c: &str) -> (String, String) {
    if v.is_heap() {
        (format!("({c} != NULL)"), c.to_string())
    } else {
        (format!("{c}.has"), slot_read(v, &format!("{c}.v")))
    }
}

/// A list of `Bit`s: a byte per element (`ol_blist_*` in the runtime).
fn is_bytes(t: &Ty) -> bool {
    matches!(t, Ty::List(e) if **e == Ty::Bit)
}

fn elem(t: &Ty) -> Ty {
    match t {
        Ty::List(e) | Ty::Map(e) => (**e).clone(),
        _ => Ty::Bot,
    }
}

fn slot_read(e: &Ty, s: &str) -> String {
    match e {
        Ty::Float => format!("{s}.f"),
        Ty::Bool => format!("({s}.i != 0)"),
        t if t.is_heap() => format!("(({}){s}.p)", cty(t)),
        _ => format!("{s}.i"),
    }
}

fn slot_make(e: &Ty, v: &str) -> String {
    match e {
        Ty::Float => format!("((ol_slot){{.f = {v}}})"),
        t if t.is_heap() => format!("((ol_slot){{.p = {v}}})"),
        _ => format!("((ol_slot){{.i = (int64_t)({v})}})"),
    }
}

/// The bit mask of a record's fields that hold counted objects.
fn heap_mask(fs: &[(String, Ty)]) -> u64 {
    slots_mask(fs.iter().map(|(_, t)| t))
}

fn slots_mask<'t>(ts: impl Iterator<Item = &'t Ty>) -> u64 {
    ts.enumerate()
        .filter(|(_, t)| t.is_heap())
        .fold(0u64, |m, (i, _)| m | (1u64 << i))
}

/// The record shapes of a tuple and a Result's two sides (olang_rt.h).
const SHAPE_TUPLE: i32 = -1;
const SHAPE_OK: i32 = -2;
const SHAPE_ERR: i32 = -3;

/// Two parts of structures compared under olang's `==`, where kinds that
/// differ make the values unequal.
fn same_part_kind(t: &Ty, u: &Ty) -> bool {
    t == u
}

fn field_index(fs: &[(String, Ty)], name: &str) -> Option<usize> {
    fs.iter().position(|(n, _)| n == name)
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn sanitize_comment(s: &str) -> String {
    s.replace("*/", "* /")
}

pub(crate) fn c_string(s: &str) -> String {
    let mut out = String::from("\"");
    for &b in s.as_bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'?' => out.push_str("\\?"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                let _ = write!(out, "\\{:03o}", b);
            }
        }
    }
    out.push('"');
    out
}

/// What olang's `typeof` answers for a value of kind `t` (not a `Dyn`).
fn type_name(t: &Ty) -> String {
    match t {
        Ty::Bot | Ty::Unit => "Unit",
        Ty::Int | Ty::Bit => "Int",
        Ty::Float => "Float",
        Ty::Bool => "Bool",
        Ty::Str => "String",
        Ty::List(_) => "List",
        Ty::Map(_) => "Map",
        Ty::Rec(_) | Ty::Sum(_) => "Object",
        Ty::Tuple(_) => "Tuple",
        Ty::Res(..) => "Result",
        Ty::Fun(..) => "Function",
        Ty::Struct(n, _) | Ty::Enum(n, _) => return n.clone(),
        Ty::Opt(x) => return type_name(x),
        Ty::Dyn(_) => "Unit",
    }
    .to_string()
}

/// The C double of a number of kind `t` (an Int or a Float).
fn as_double(c: &str, t: &Ty) -> String {
    match t {
        Ty::Int => format!("((double)({c}))"),
        _ => c.to_string(),
    }
}

fn float_lit(f: f64) -> String {
    let s = format!("{f:?}");
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
        format!("({s})")
    } else {
        format!("({s}.0)")
    }
}

struct Gen<'a> {
    p: &'a Program,
    t: &'a Typed,
    lits: String,
    lit_ids: HashMap<String, usize>,
    /// Per-kind functions (printing and `==` of lists, maps, records),
    /// made on first use.
    helpers: String,
    helper_ids: HashMap<(u8, Ty), String>,
    /// Each record shape's number (its field names in order), from 1.
    shapes: HashMap<Vec<String>, i32>,
    /// The immortal records of variants without a payload, by name.
    unit_variants: BTreeSet<String>,
    /// For each instance, the parameter (its position among the
    /// function's parameters, captures first) it owns instead of borrowing: a map accumulator the
    /// body reads and then writes (`handover_marks`). Callers pass it a
    /// count of its own; a fold hands its accumulator over.
    own_param: Vec<Option<usize>>,
    /// For each function with such a parameter, the reads of it (by
    /// expression id) where its map is handed to `map_set`.
    own_marks: HashMap<FnId, std::collections::HashSet<usize>>,
    /// Whether `xs[i] = f(xs[i], ..)` may hand the element to `f`.
    hand_over: bool,
    /// Whether this is typed code inside a boxed program.
    island: bool,
    /// Per instance: its first parameter, when a variant owning it can
    /// update that record in place (`reusable_first`).
    reuse_first: HashMap<usize, Option<VarId>>,
    /// Instances whose owning variant is called.
    own_wanted: BTreeSet<usize>,
}

/// An expression's C value: a side-effect-free C expression, and for a
/// heap value whether the consumer owns a count of it.
#[derive(Clone)]
struct V {
    c: String,
    owned: bool,
    /// A Float not yet checked finite, and how to recompute it with every
    /// operation checked (`force` uses it to name the operation that
    /// failed).
    chk: Option<Chk>,
    /// Pending Float locals (`FnGen::pending` ids) this value was computed
    /// from by `+ - *` only: when it is finite, so are they.
    deps: Vec<usize>,
}

/// A Float local stored without its finite check. The check is made
/// later, where the value (or one computed from it by `+ - *`, which keep a
/// non-finite value non-finite) is used in any other way, before anything
/// that could fail or be seen, and before the C scope it was made in ends.
/// Its recomputation stays valid until then: whatever it reads is either
/// unchanged or the pending check is made before the write.
struct Pend {
    id: usize,
    var: VarId,
    /// The C block depth it was stored at.
    depth: usize,
    /// The checked recomputation of the stored value, in olang's order.
    stmts: Vec<String>,
    deps: Vec<usize>,
    /// The places its recomputation reads.
    reads: Vec<Place>,
}

/// The checked recomputation of a Float expression: statements in
/// evaluation order and the name holding the result.
#[derive(Clone)]
struct Chk {
    stmts: Vec<String>,
    name: String,
}

impl V {
    fn new(c: String, owned: bool) -> V {
        V {
            c,
            owned,
            chk: None,
            deps: Vec::new(),
        }
    }
    fn plain(c: impl Into<String>) -> V {
        V::new(c.into(), false)
    }
}

impl<'a> Gen<'a> {
    /// What gives the C its olang lines and names: every function and
    /// top-level `let` named.
    fn debug(&self, lines: Option<&Path>, reach: &BTreeSet<usize>) -> Debug {
        let mut debug = if self.p.files.is_empty() {
            Debug::new(
                lines.is_some(),
                vec![lines.unwrap_or(Path::new("")).to_path_buf()],
                RUNTIME,
            )
        } else {
            let paths = self.p.files.iter().map(|f| f.path.clone()).collect();
            let bases = self.p.files.iter().map(|f| f.base).collect();
            Debug::new(lines.is_some(), paths, RUNTIME).with_bases(bases)
        };
        for (i, name) in self.p.globals.iter().enumerate() {
            let file = self.p.global_files.get(i).copied().unwrap_or(0);
            debug.name(format!("g{i}"), name, file, "");
        }
        for &i in reach {
            let Some(f) = self.t.insts[i].func else {
                continue;
            };
            let func = &self.p.funcs[f];
            debug.name(self.fname(i), &func.name, func.file, "");
            debug.name(self.fname_owning(i), &func.name, func.file, "_own");
        }
        debug
    }

    fn fname(&self, i: usize) -> String {
        let inst = &self.t.insts[i];
        let f = inst.func.expect("not main");
        format!("olf{}_{}", i, sanitize(&self.p.funcs[f].name))
    }

    /// The variant of an instance that owns its first argument.
    fn fname_owning(&self, i: usize) -> String {
        format!("{}_own", self.fname(i))
    }

    /// The instance's first parameter, when its owning variant may write
    /// that record in place (see `reusable_first`).
    fn reusable(&mut self, i: usize) -> Option<VarId> {
        if let Some(&r) = self.reuse_first.get(&i) {
            return r;
        }
        let inst = &self.t.insts[i];
        let r = inst
            .func
            .and_then(|f| reusable_first(&self.p.funcs[f], f, inst, i));
        self.reuse_first.insert(i, r);
        r
    }

    fn signature(&self, i: usize) -> String {
        self.signature_named(i, &self.fname(i))
    }

    fn signature_named(&self, i: usize, name: &str) -> String {
        let inst = &self.t.insts[i];
        let func = &self.p.funcs[inst.func.unwrap()];
        let params: Vec<String> = func
            .params
            .iter()
            .zip(&inst.args)
            .map(|(&v, t)| format!("{} v{}", cty(t), v))
            .collect();
        // The call depth travels as an argument: a register, not a
        // global counter every call would write.
        format!(
            "{} {}(int64_t d_{}{})",
            cty(&inst.ret),
            name,
            if params.is_empty() { "" } else { ", " },
            params.join(", ")
        )
    }

    /// The number of a record shape, made on first use.
    fn shape_id(&mut self, fs: &[(String, Ty)]) -> i32 {
        let names: Vec<String> = fs.iter().map(|(n, _)| n.clone()).collect();
        let next = self.shapes.len() as i32 + 1;
        *self.shapes.entry(names).or_insert(next)
    }

    /// The C expression giving the slot of field `name` in a record `r` of
    /// one of the shapes `ss`, or -1 where its shape lacks it.
    fn sum_slot(&mut self, ss: &[Vec<(String, Ty)>], name: &str, r: &str) -> String {
        let mut cases = Vec::new();
        for fs in ss {
            if let Some(i) = field_index(fs, name) {
                let id = self.shape_id(fs);
                cases.push((id, i));
            }
        }
        // One case per slot position: shapes with the field at the same
        // slot share it.
        let mut by_slot: Vec<(usize, Vec<i32>)> = Vec::new();
        for (id, i) in cases {
            match by_slot.iter_mut().find(|(j, _)| *j == i) {
                Some((_, ids)) => ids.push(id),
                None => by_slot.push((i, vec![id])),
            }
        }
        let mut c = "-1".to_string();
        for (i, ids) in by_slot.iter().rev() {
            let test: Vec<String> = ids.iter().map(|id| format!("{r}->shape == {id}")).collect();
            c = format!("(({}) ? {i} : {c})", test.join(" || "));
        }
        c
    }

    /// A variant without a payload: one immortal record, made on first
    /// use.
    fn unit_variant(&mut self, en: usize, v: usize) -> String {
        self.empty_rec(&format!("ol_lit_u{en}_{v}"), v)
    }

    /// An immortal record of no slots, of the shape given.
    fn empty_rec(&mut self, name: &str, shape: usize) -> String {
        if self.unit_variants.insert(name.to_string()) {
            let _ = writeln!(
                self.lits,
                "static ol_rec {name} = {{{{-1, OL_TAG_REC}}, 0, {shape}, 0}};"
            );
        }
        format!("(&{name})")
    }

    fn lit(&mut self, s: &str) -> String {
        let n = self.lit_ids.len();
        let id = *self.lit_ids.entry(s.to_string()).or_insert(n);
        if id == n {
            let _ = writeln!(
                self.lits,
                "OL_STR_LIT(ol_lit{}, {}, {});",
                id,
                c_string(s),
                s.len()
            );
        }
        format!("(&ol_lit{id})")
    }

    /// A C statement writing `c` (of kind `t`) to the buffer `b`; `top`
    /// prints a String as its text, inside a container it is quoted.
    fn put_code(&mut self, b: &str, c: &str, t: &Ty, top: bool) -> String {
        match t {
            Ty::Int | Ty::Bit => format!("ol_buf_int({b}, {c});"),
            Ty::Float => format!("ol_buf_float({b}, {c});"),
            Ty::Bool => format!("ol_buf_bool({b}, {c});"),
            Ty::Str if top => format!("ol_buf_str({b}, {c});"),
            Ty::Str => format!("ol_buf_quoted({b}, {c});"),
            Ty::Unit | Ty::Bot => format!("ol_buf_put({b}, \"()\", 2);"),
            Ty::Dyn(ms) => {
                // Each kind the value may be, printed as that kind.
                let mut out = format!("switch (ol_dyn_class({c})) {{ ");
                for m in ms {
                    let cls = dyn_tag(m).unwrap_or(0);
                    let x = slot_read(m, &format!("{c}->f[0]"));
                    let inner = if *m == Ty::Unit {
                        format!("ol_buf_put({b}, \"()\", 2);")
                    } else {
                        self.put_code(b, &x, m, top)
                    };
                    out.push_str(&format!("case {cls}: {{ {inner} break; }} "));
                }
                out.push_str("default: ol_buf_put(");
                out.push_str(b);
                out.push_str(", \"()\", 2); }");
                out
            }
            Ty::Opt(v) => {
                let (has, val) = opt_parts(v, c);
                let inner = self.put_code(b, &val, v, top);
                format!("if ({has}) {{ {inner} }} else ol_buf_put({b}, \"()\", 2);")
            }
            Ty::List(_)
            | Ty::Map(_)
            | Ty::Rec(_)
            | Ty::Sum(_)
            | Ty::Tuple(_)
            | Ty::Res(..)
            | Ty::Struct(..)
            | Ty::Enum(..) => {
                let f = self.show_fn(t);
                format!("{f}({b}, {c});")
            }
            // Inference refuses printing a function.
            Ty::Fun(..) => unreachable!("a function is never printed in typed code"),
        }
    }

    /// Statements printing items `ts` held in the slots of record `x`,
    /// separated by commas.
    fn put_slots(&mut self, body: &mut String, ts: &[Ty]) {
        for (i, t) in ts.iter().enumerate() {
            if i > 0 {
                let _ = writeln!(body, "    ol_buf_put(b, \", \", 2);");
            }
            let x = slot_read(t, &format!("x->f[{i}]"));
            let item = self.put_code("b", &x, t, false);
            let _ = writeln!(body, "    {item}");
        }
    }

    /// The function printing a list, map or record of kind `t`, as olang
    /// prints it.
    fn show_fn(&mut self, t: &Ty) -> String {
        if let Some(f) = self.helper_ids.get(&(0, t.clone())) {
            return f.clone();
        }
        let mut body = String::new();
        let put = |b: &mut String, s: &str| {
            let _ = writeln!(b, "    ol_buf_put(b, {}, {});", c_string(s), s.len());
        };
        match t {
            Ty::List(e) => {
                put(&mut body, "[");
                let x = slot_read(e, "x->data[i]");
                let item = self.put_code("b", &x, e, false);
                let _ = writeln!(
                    body,
                    "    for (int64_t i = 0; i < x->len; i++) {{\n        if (i) ol_buf_put(b, \", \", 2);\n        {item}\n    }}"
                );
                put(&mut body, "]");
            }
            Ty::Map(v) => {
                put(&mut body, "#{");
                let x = slot_read(v, "x->vals[i]");
                let item = self.put_code("b", &x, v, false);
                let _ = writeln!(
                    body,
                    "    for (int64_t i = 0; i < x->len; i++) {{\n        if (i) ol_buf_put(b, \", \", 2);\n        ol_buf_quoted(b, x->keys[i]);\n        ol_buf_put(b, \": \", 2);\n        {item}\n    }}"
                );
                put(&mut body, "}");
            }
            Ty::Rec(fs) => {
                if fs.is_empty() {
                    put(&mut body, "{}");
                } else {
                    for (i, (n, ft)) in fs.iter().enumerate() {
                        put(
                            &mut body,
                            &format!("{}{n}: ", if i == 0 { "{ " } else { ", " }),
                        );
                        let x = slot_read(ft, &format!("x->f[{i}]"));
                        let item = self.put_code("b", &x, ft, false);
                        let _ = writeln!(body, "    {item}");
                    }
                    put(&mut body, " }");
                }
            }
            Ty::Sum(ss) => {
                // Each shape printed as its own record.
                for fs in ss {
                    let id = self.shape_id(fs);
                    let f = self.show_fn(&Ty::Rec(fs.clone()));
                    let _ = writeln!(body, "    if (x->shape == {id}) {{ {f}(b, x); return; }}");
                }
            }
            Ty::Tuple(ts) => {
                put(&mut body, "(");
                self.put_slots(&mut body, ts);
                put(&mut body, ")");
            }
            Ty::Res(ok, err) => {
                for (shape, name, t) in [(SHAPE_OK, "Ok(", ok), (SHAPE_ERR, "Err(", err)] {
                    let _ = writeln!(body, "    if (x->shape == {shape}) {{");
                    put(&mut body, name);
                    self.put_slots(&mut body, std::slice::from_ref(&**t));
                    put(&mut body, ")");
                    let _ = writeln!(body, "    }}");
                }
            }
            Ty::Struct(name, fs) => {
                if fs.is_empty() {
                    put(&mut body, &format!("{name} {{}}"));
                } else {
                    for (i, (n, ft)) in fs.iter().enumerate() {
                        put(
                            &mut body,
                            &format!(
                                "{}{n}: ",
                                if i == 0 {
                                    format!("{name} {{ ")
                                } else {
                                    ", ".into()
                                }
                            ),
                        );
                        let x = slot_read(ft, &format!("x->f[{i}]"));
                        let item = self.put_code("b", &x, ft, false);
                        let _ = writeln!(body, "    {item}");
                    }
                    put(&mut body, " }");
                }
            }
            Ty::Enum(_, vs) => {
                for (i, (name, ts)) in vs.iter().enumerate() {
                    let _ = writeln!(body, "    if (x->shape == {i}) {{");
                    put(&mut body, name);
                    if !ts.is_empty() {
                        put(&mut body, "(");
                        self.put_slots(&mut body, ts);
                        put(&mut body, ")");
                    }
                    let _ = writeln!(body, "    }}");
                }
            }
            _ => unreachable!("show_fn of {t}"),
        }
        let name = format!("ol_show{}", self.helper_ids.len());
        let _ = write!(
            self.helpers,
            "static void {name}(ol_buf *b, {} x) {{\n{body}}}\n\n",
            cty(t)
        );
        self.helper_ids.insert((0, t.clone()), name.clone());
        name
    }

    /// A C expression: whether `a` (of kind `ta`) equals `b` (of kind
    /// `tb`) under olang's `==`. Both must be free of side effects; they
    /// may be read more than once.
    fn eq_code(&mut self, a: &str, ta: &Ty, b: &str, tb: &Ty) -> String {
        match (ta, tb) {
            (Ty::Bot, _) | (_, Ty::Bot) => "false".into(),
            // Each kind a value of several may be, compared as that kind.
            (Ty::Dyn(ms), _) => {
                let mut c = "false".to_string();
                for m in ms.iter().rev() {
                    let cls = dyn_tag(m).unwrap_or(0);
                    let x = if *m == Ty::Unit {
                        "0".to_string()
                    } else {
                        slot_read(m, &format!("{a}->f[0]"))
                    };
                    let inner = self.eq_code(&x, m, b, tb);
                    c = format!("(ol_dyn_class({a}) == {cls} ? ({inner}) : {c})");
                }
                c
            }
            (_, Ty::Dyn(_)) => self.eq_code(b, tb, a, ta),
            (Ty::Unit, Ty::Unit) => "true".into(),
            (Ty::Opt(x), Ty::Unit) => format!("(!{})", opt_parts(x, a).0),
            (Ty::Unit, Ty::Opt(y)) => format!("(!{})", opt_parts(y, b).0),
            (Ty::Opt(x), Ty::Opt(y)) => {
                let (ha, va) = opt_parts(x, a);
                let (hb, vb) = opt_parts(y, b);
                let inner = self.eq_code(&va, x, &vb, y);
                format!("(({ha} && {hb}) ? ({inner}) : (!{ha} && !{hb}))")
            }
            (Ty::Opt(x), y) => {
                let (ha, va) = opt_parts(x, a);
                let inner = self.eq_code(&va, x, b, y);
                format!("({ha} && ({inner}))")
            }
            (x, Ty::Opt(y)) => {
                let (hb, vb) = opt_parts(y, b);
                let inner = self.eq_code(a, x, &vb, y);
                format!("({hb} && ({inner}))")
            }
            (Ty::Int, Ty::Int) | (Ty::Float, Ty::Float) | (Ty::Bool, Ty::Bool) => {
                format!("({a} == {b})")
            }
            (Ty::Int, Ty::Float) => format!("(ol_cmp_if({a}, {b}) == 0)"),
            (Ty::Float, Ty::Int) => format!("(ol_cmp_if({b}, {a}) == 0)"),
            (Ty::Str, Ty::Str) => format!("ol_str_eq({a}, {b})"),
            (Ty::List(x), Ty::List(y)) | (Ty::Map(x), Ty::Map(y))
                if **x == Ty::Bot || **y == Ty::Bot =>
            {
                format!("({a}->len == 0 && {b}->len == 0)")
            }
            (Ty::List(_), Ty::List(_)) if ta != tb => {
                let f = self.eq_fn2(ta, tb);
                format!("{f}({a}, {b})")
            }
            (Ty::List(_), Ty::List(_)) | (Ty::Map(_), Ty::Map(_)) => {
                let f = self.eq_fn(ta);
                format!("{f}({a}, {b})")
            }
            (Ty::Rec(f), Ty::Rec(g)) if f == g => {
                let h = self.eq_fn(ta);
                format!("{h}({a}, {b})")
            }
            (Ty::Rec(f), Ty::Rec(g)) => {
                // The same keys in another order compare by name; other
                // keys are a different record.
                let same = f.len() == g.len() && f.iter().all(|(n, _)| field_index(g, n).is_some());
                if !same {
                    return "false".into();
                }
                let mut parts = Vec::new();
                for (i, (n, t)) in f.iter().enumerate() {
                    let j = field_index(g, n).unwrap();
                    let u = &g[j].1;
                    if t != u {
                        // Inside a structure kinds are strict: 1 and 1.0
                        // differ.
                        parts.push("false".to_string());
                        continue;
                    }
                    let x = slot_read(t, &format!("{a}->f[{i}]"));
                    let y = slot_read(u, &format!("{b}->f[{j}]"));
                    parts.push(self.part_eq_code(&x, t, &y, u));
                }
                if parts.is_empty() {
                    "true".into()
                } else {
                    format!("({})", parts.join(" && "))
                }
            }
            (Ty::Tuple(x), Ty::Tuple(y)) => {
                if x.len() != y.len() {
                    return "false".into();
                }
                let parts = self.slots_eq(a, x, b, y);
                format!("({a} == {b} || {parts})")
            }
            (Ty::Res(x1, x2), Ty::Res(y1, y2)) => {
                let ok = self.slots_eq(
                    a,
                    std::slice::from_ref(&**x1),
                    b,
                    std::slice::from_ref(&**y1),
                );
                let err = self.slots_eq(
                    a,
                    std::slice::from_ref(&**x2),
                    b,
                    std::slice::from_ref(&**y2),
                );
                format!("({a}->shape == {b}->shape && ({a}->shape == {SHAPE_OK} ? {ok} : {err}))")
            }
            (Ty::Struct(n, x), Ty::Struct(m, y)) => {
                if n != m {
                    return "false".into();
                }
                let xs: Vec<Ty> = x.iter().map(|(_, t)| t.clone()).collect();
                let ys: Vec<Ty> = y.iter().map(|(_, t)| t.clone()).collect();
                let parts = self.slots_eq(a, &xs, b, &ys);
                format!("({a} == {b} || {parts})")
            }
            (Ty::Enum(n, x), Ty::Enum(m, y)) => {
                if n != m {
                    return "false".into();
                }
                let mut by_variant = String::from("true");
                for (i, ((_, xs), (_, ys))) in x.iter().zip(y).enumerate().rev() {
                    let parts = self.slots_eq(a, xs, b, ys);
                    by_variant = format!("({a}->shape == {i} ? {parts} : {by_variant})");
                }
                format!("({a}->shape == {b}->shape && {by_variant})")
            }
            // Kinds that differ are never equal.
            _ => "false".into(),
        }
    }

    /// `==` of two parts of structures. Two values of several kinds are
    /// compared strictly, as olang compares inside a structure: of the
    /// same kind (1 and 1.0 differ), then equal as that kind.
    fn part_eq_code(&mut self, a: &str, ta: &Ty, b: &str, tb: &Ty) -> String {
        let (Ty::Dyn(ms), Ty::Dyn(_)) = (ta, tb) else {
            return self.eq_code(a, ta, b, tb);
        };
        let mut c = "false".to_string();
        for m in ms.iter().rev() {
            let cls = dyn_tag(m).unwrap_or(0);
            let inner = if *m == Ty::Unit {
                "true".to_string()
            } else {
                let x = slot_read(m, &format!("{a}->f[0]"));
                let y = slot_read(m, &format!("{b}->f[0]"));
                self.part_eq_code(&x, m, &y, m)
            };
            c = format!("(ol_dyn_class({a}) == {cls} ? ({inner}) : {c})");
        }
        format!("(ol_dyn_class({a}) == ol_dyn_class({b}) && {c})")
    }

    /// Whether the slots of records `a` and `b` (holding kinds `xs`, `ys`)
    /// are equal, one by one; slots of different kinds are unequal.
    fn slots_eq(&mut self, a: &str, xs: &[Ty], b: &str, ys: &[Ty]) -> String {
        let mut parts = Vec::new();
        for (i, (t, u)) in xs.iter().zip(ys).enumerate() {
            if !same_part_kind(t, u) || *t == Ty::Bot {
                parts.push("false".to_string());
                continue;
            }
            let x = slot_read(t, &format!("{a}->f[{i}]"));
            let y = slot_read(u, &format!("{b}->f[{i}]"));
            parts.push(self.part_eq_code(&x, t, &y, u));
        }
        if parts.is_empty() {
            "true".into()
        } else {
            format!("({})", parts.join(" && "))
        }
    }

    /// The function comparing two lists, maps or records of kind `t`.
    /// A C function: whether two lists of different item kinds are equal,
    /// item by item as olang compares inside a structure.
    fn eq_fn2(&mut self, ta: &Ty, tb: &Ty) -> String {
        let key = (2, Ty::Tuple(vec![ta.clone(), tb.clone()]));
        if let Some(f) = self.helper_ids.get(&key) {
            return f.clone();
        }
        let (Ty::List(e), Ty::List(f)) = (ta, tb) else {
            unreachable!("eq_fn2 of {ta} and {tb}")
        };
        let x = slot_read(e, "a->data[i]");
        let y = slot_read(f, "b->data[i]");
        let eq = self.strict_part_eq(&x, e, &y, f);
        let name = format!("ol_eq{}", self.helper_ids.len());
        self.helper_ids.insert(key, name.clone());
        let _ = write!(
            self.helpers,
            "static bool {name}({} a, {} b) {{\n    if (a->len != b->len) return false;\n    for (int64_t i = 0; i < a->len; i++)\n        if (!({eq})) return false;\n    return true;\n}}\n\n",
            cty(ta),
            cty(tb)
        );
        name
    }

    /// `==` of items of kinds `ta` and `tb` (which may differ) inside two
    /// lists: of one kind, then equal as that kind.
    fn strict_part_eq(&mut self, a: &str, ta: &Ty, b: &str, tb: &Ty) -> String {
        if ta == tb {
            return self.part_eq_code(a, ta, b, tb);
        }
        match (ta, tb) {
            (Ty::Bot, _) | (_, Ty::Bot) => return "false".into(),
            (Ty::List(x), Ty::List(y)) if **x == Ty::Bot || **y == Ty::Bot => {
                return format!("({a}->len == 0 && {b}->len == 0)");
            }
            (Ty::List(_), Ty::List(_)) => {
                let f = self.eq_fn2(ta, tb);
                return format!("{f}({a}, {b})");
            }
            _ => {}
        }
        // each kind either may be: (test, value)
        let sides = |v: &str, t: &Ty| -> Vec<(String, Ty, String)> {
            match t {
                Ty::Dyn(ms) => ms
                    .iter()
                    .map(|m| {
                        let val = if *m == Ty::Unit {
                            "0".to_string()
                        } else {
                            slot_read(m, &format!("{v}->f[0]"))
                        };
                        (
                            format!("ol_dyn_class({v}) == {}", dyn_tag(m).unwrap_or(0)),
                            m.clone(),
                            val,
                        )
                    })
                    .collect(),
                t => vec![("true".to_string(), t.clone(), v.to_string())],
            }
        };
        let mut alts = Vec::new();
        for (ca, m, va) in sides(a, ta) {
            for (cb, n, vb) in sides(b, tb) {
                if dyn_class(&m) != dyn_class(&n) {
                    continue;
                }
                let inner = if m == n && m == Ty::Unit {
                    "true".to_string()
                } else if m == n {
                    self.part_eq_code(&va, &m, &vb, &n)
                } else if matches!((&m, &n), (Ty::List(_), Ty::List(_))) {
                    self.strict_part_eq(&va, &m, &vb, &n)
                } else {
                    continue;
                };
                alts.push(format!("({ca} && {cb} && ({inner}))"));
            }
        }
        if alts.is_empty() {
            "false".into()
        } else {
            format!("({})", alts.join(" || "))
        }
    }

    fn eq_fn(&mut self, t: &Ty) -> String {
        if let Some(f) = self.helper_ids.get(&(1, t.clone())) {
            return f.clone();
        }
        let mut body = String::from("    if (a == b) return true;\n");
        match t {
            Ty::List(e) => {
                let x = slot_read(e, "a->data[i]");
                let y = slot_read(e, "b->data[i]");
                let eq = self.part_eq_code(&x, e, &y, e);
                let _ = writeln!(
                    body,
                    "    if (a->len != b->len) return false;\n    for (int64_t i = 0; i < a->len; i++)\n        if (!({eq})) return false;"
                );
            }
            Ty::Map(v) => {
                let x = slot_read(v, "a->vals[i]");
                let y = slot_read(v, "b->vals[j]");
                let eq = self.part_eq_code(&x, v, &y, v);
                let _ = writeln!(
                    body,
                    "    if (a->len != b->len) return false;\n    for (int64_t i = 0; i < a->len; i++) {{\n        int64_t j = ol_map_find(b, a->keys[i]->data, a->keys[i]->len, a->hashes[i]);\n        if (j < 0 || !({eq})) return false;\n    }}"
                );
            }
            Ty::Rec(fs) => {
                for (i, (_, ft)) in fs.iter().enumerate() {
                    let x = slot_read(ft, &format!("a->f[{i}]"));
                    let y = slot_read(ft, &format!("b->f[{i}]"));
                    let eq = self.part_eq_code(&x, ft, &y, ft);
                    let _ = writeln!(body, "    if (!({eq})) return false;");
                }
            }
            _ => unreachable!("eq_fn of {t}"),
        }
        body.push_str("    return true;\n");
        let c = cty(t);
        let name = format!("ol_eq{}", self.helper_ids.len());
        let _ = write!(
            self.helpers,
            "static bool {name}({c} a, {c} b) {{\n{body}}}\n\n"
        );
        self.helper_ids.insert((1, t.clone()), name.clone());
        name
    }

    fn function(&mut self, i: usize) -> String {
        self.function_variant(i, false)
    }

    /// An instance's C function; with `owning`, its variant that owns its
    /// first argument (a record it may write in place, `reusable_first`).
    fn function_variant(&mut self, i: usize, owning: bool) -> String {
        let t = self.t;
        let inst = &t.insts[i];
        let func = match inst.func {
            None => &self.p.main,
            Some(f) => &self.p.funcs[f],
        };
        let own_first = if owning { self.reusable(i) } else { None };
        let mut fg = FnGen {
            own_first,
            g: self,
            inst,
            body: String::new(),
            depth: 1,
            tmp: 0,
            held: Vec::new(),
            line: func.line,
            hoisted: HashMap::new(),
            pending: Vec::new(),
            pend_seq: 0,
            tail: std::collections::HashSet::new(),
            restarts: false,
            over: HashMap::new(),
            own_var: None,
            marks: std::collections::HashSet::new(),
            moving: None,
            handing: false,
            ranges: HashMap::new(),
            proven: std::collections::HashSet::new(),
            row_min: HashMap::new(),
            checked_copy: false,
            inlined: Vec::new(),
            calls: BTreeMap::new(),
        };
        if let (Some(f), Some(k)) = (inst.func, fg.g.own_param[i]) {
            fg.own_var = Some(func.params[k]);
            fg.marks = fg.g.own_marks.get(&f).cloned().unwrap_or_default();
        }
        if let Some(f) = inst.func {
            tail_self_calls(&func.body, f, func.params.len(), &mut fg.tail);
            fg.tail.retain(|id| inst.calls.get(id) == Some(&i));
        }
        let is_main = inst.func.is_none();
        let result = fg.ex(&func.body);
        fg.flush_all();
        let locals: Vec<(String, String)> = func
            .vars
            .iter()
            .enumerate()
            .map(|(v, name)| (format!("v{v}"), name.clone()))
            .collect();
        let mut out = function_mark(0, func.line, &locals);
        if is_main {
            // the top level is no function's frame: errors here list none
            out.push_str(
                "static int ol_program(void) {\n    const int64_t d_ = -1;\n    (void)d_;\n",
            );
        } else if let Some(p) = own_first {
            // ol_fn{i} is the plain variant's, written before this one.
            let _ = writeln!(
                out,
                "static {} {{",
                fg.g.signature_named(i, &fg.g.fname_owning(i))
            );
            let _ = writeln!(out, "    ol_frames[d_] = &ol_fn{i};");
            let _ = writeln!(out, "    {} ol_r = {};", cty(&inst.ret), zero(&inst.ret));
            // The fields the body reads, taken before the record can be
            // written in place: a parameter keeps its value.
            if let Ty::Rec(fs) = &inst.args[0] {
                for (k, (_, ft)) in fs.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "    {} s{p}_{k} = {};",
                        cty(ft),
                        slot_read(ft, &format!("v{p}->f[{k}]"))
                    );
                }
            }
        } else {
            let mut more = String::new();
            if fg.g.island {
                // a callee called at two places is left out
                let calls: Vec<String> = fg
                    .calls
                    .iter()
                    .filter_map(
                        |(callee, places)| match places.iter().collect::<Vec<_>>()[..] {
                            [place] => {
                                Some(format!("{{{callee}, {}}}", crate::report::c_place(*place)))
                            }
                            _ => None,
                        },
                    )
                    .collect();
                let table = if calls.is_empty() {
                    "0".to_string()
                } else {
                    let _ = writeln!(
                        out,
                        "static const struct ol_call ol_calls{i}[] = {{ {} }};",
                        calls.join(", ")
                    );
                    format!("ol_calls{i}")
                };
                more = format!(
                    ", {}, {}, {}, {table}",
                    i + 1,
                    crate::report::line_of(func.line),
                    calls.len()
                );
            }
            let _ = writeln!(
                out,
                "static const struct ol_fn ol_fn{i} = {{ {}, {}{more} }};",
                c_string(&fg.g.p.frame_name(func)),
                func.located
            );
            let _ = writeln!(out, "static {} {{", fg.g.signature(i));
            let _ = writeln!(out, "    ol_frames[d_] = &ol_fn{i};");
            let _ = writeln!(out, "    {} ol_r = {};", cty(&inst.ret), zero(&inst.ret));
        }
        let params: std::collections::HashSet<VarId> = func.params.iter().copied().collect();
        for (v, ty) in inst.vars.iter().enumerate() {
            if params.contains(&v) {
                continue;
            }
            let _ = writeln!(
                out,
                "    {} v{} = {}; /* {} */",
                cty(ty),
                v,
                zero(ty),
                sanitize_comment(&func.vars[v])
            );
        }
        if fg.restarts {
            // A tail call hands the new arguments to these, so a heap
            // parameter the frame computed outlives what it came from.
            for (&v, ty) in func.params.iter().zip(&inst.args) {
                if ty.is_heap() {
                    let _ = writeln!(out, "    {} ol_tp{v} = NULL;", cty(ty));
                }
            }
            out.push_str("ol_top:;\n");
        }
        // Declared parameter kinds a value of several kinds must turn out
        // to be.
        for (k, (&v, ty)) in func.params.iter().zip(&inst.args).enumerate() {
            if let (Ty::Dyn(ms), Some(Some(d))) = (ty, func.param_decls.get(k)) {
                let _ = writeln!(
                    out,
                    "    if (OL_UNLIKELY(!({}))) {{ OL_AT({}); ol_fail_decl(\"parameter '{}' of {}\", \"{}\", ol_dyn_name(v{v})); }}",
                    dyn_fits(d, ms, &format!("v{v}")),
                    Where(func.line),
                    func.vars[v],
                    func.name,
                    d.name()
                );
            }
        }
        out.push_str(&fg.body);
        if is_main {
            fg.discard(result, &mut out);
            // The top level's locals (a `for` item, a pattern's parts) are
            // dropped as a function's are, so nothing is left unowned.
            for (v, ty) in inst.vars.iter().enumerate() {
                if ty.is_heap() {
                    let _ = writeln!(out, "    ol_release(v{v});");
                }
            }
            out.push_str("    fflush(stdout);\n    return 0;\n}\n\n");
            return out;
        }
        // The body's value is the result, unless every path returned.
        let ret = &inst.ret;
        let body_ty = &inst.exprs[func.body.id];
        if *body_ty != Ty::Bot && *ret != Ty::Bot {
            let c = fg.conv(&result, body_ty, ret);
            let _ = writeln!(out, "{}    ol_r = {c};", line_mark(last_line(&func.body)));
        } else {
            fg.discard(result, &mut out);
        }
        out.push_str("ol_exit:;\n");
        if let (Some(d), Ty::Dyn(ms)) = (&func.ret_decl, &inst.ret) {
            let _ = writeln!(
                out,
                "    if (OL_UNLIKELY(!({}))) {{ OL_AT({}); ol_fail_decl(\"return value of {}\", \"{}\", ol_dyn_name(ol_r)); }}",
                dyn_fits(d, ms, "ol_r"),
                Where(func.line),
                func.name,
                d.name()
            );
        }
        for (v, ty) in inst.vars.iter().enumerate() {
            if ty.is_heap() && !params.contains(&v) {
                let _ = writeln!(out, "    ol_release(v{v});");
            }
        }
        if let Some(v) = fg.own_var {
            // NULL once handed over
            let _ = writeln!(out, "    ol_release(v{v});");
        }
        if fg.restarts {
            for (&v, ty) in func.params.iter().zip(&inst.args) {
                if ty.is_heap() {
                    let _ = writeln!(out, "    ol_release(ol_tp{v});");
                }
            }
        }
        // The owned first argument, unless the record update took it.
        if let Some(p) = own_first {
            let _ = writeln!(out, "    ol_release(v{p});");
        }
        out.push_str("    return ol_r;\n}\n\n");
        out
    }
}

/// A failing check's place as the C code gives it: `OL_W(line)`, which
/// adds the call depth only on the failing path.
#[derive(Clone, Copy)]
struct Where(u32);

impl std::fmt::Display for Where {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OL_W({})", crate::report::c_place(self.0))
    }
}

struct FnGen<'g, 'a> {
    g: &'g mut Gen<'a>,
    /// In an owning variant: the first parameter, a record this call owns.
    /// Its fields are read from the copies `s<v>_<k>` made on entry, and
    /// its one `{ ...p, .. }` writes it in place.
    own_first: Option<VarId>,
    inst: &'a Inst,
    body: String,
    depth: usize,
    tmp: usize,
    /// Lists a `for` loop holds a count on while it runs; a `return`
    /// inside drops them.
    held: Vec<String>,
    /// The olang line the C being written is for (`line_mark`).
    line: u32,
    /// Lists whose buffer and length a loop keeps in locals.
    hoisted: HashMap<VarId, (String, String)>,
    /// Float locals stored and not yet checked finite, oldest first.
    pending: Vec<Pend>,
    pend_seq: usize,
    /// The calls (by expression id) to this same instance in tail
    /// position: they start the function again instead of nesting, as
    /// `olang run` does, so they do not count toward the call depth.
    tail: std::collections::HashSet<usize>,
    /// A tail call was written: the function has `ol_top` and owns its
    /// heap parameters through `ol_tp<v>`.
    restarts: bool,
    /// While one kind of a split operation is compiled: expressions (by
    /// id) taken as this kind, and the operand's value as that kind.
    over: HashMap<usize, (Ty, Option<V>)>,
    /// The parameter this instance owns (`Gen::own_param`), its reads
    /// where it is handed over, and whether one was just read so.
    own_var: Option<VarId>,
    marks: std::collections::HashSet<usize>,
    moving: Option<VarId>,
    /// The next `call_inst` hands its owned parameter over instead of
    /// passing a fresh count.
    handing: bool,
    /// The range of each counted loop's variable inside its loop (the
    /// variable cannot be assigned), for proving Int checks away.
    ranges: HashMap<VarId, Range>,
    /// The indexes, with the loop variable each was proved for, that the
    /// copy of the loop being written can make without a check.
    proven: std::collections::HashSet<(Shape, VarId)>,
    /// For each held list of lists: the name of its cached shortest-row
    /// length (`ol_rows_min`).
    row_min: HashMap<VarId, String>,
    /// Writing the checked copy of a counted loop: loops inside it are
    /// not copied again.
    checked_copy: bool,
    /// The lambdas written inline around the code being written, innermost
    /// last: each one's `located`.
    inlined: Vec<bool>,
    /// The places each function it calls is called at (`note_call`).
    calls: BTreeMap<usize, BTreeSet<u32>>,
}

impl FnGen<'_, '_> {
    /// Whether evaluating `e` could raise an error (or do anything else
    /// observable) on the spot: only reads, literals and Float `+ - *`
    /// cannot.
    fn fallible(&self, e: &Expr) -> bool {
        match &e.kind {
            K::Int(_) | K::Float(_) | K::Bool(_) | K::Str(_) | K::Unit | K::Read(_) => false,
            K::Bin(Op::Add | Op::Sub | Op::Mul, a, b) if self.ty(e) == Ty::Float => {
                self.fallible(a) || self.fallible(b)
            }
            _ => true,
        }
    }

    fn hoisted_of(&self, p: Place) -> Option<(String, String)> {
        match p {
            Place::Local(v) => self.hoisted.get(&v).cloned(),
            Place::Global(_) => None,
        }
    }

    /// Before a loop: the lists the loop only indexes (and writes, when it
    /// is their sole owner) get their buffer and length in locals, so the
    /// C compiler keeps them in registers. A list qualifies when every use
    /// inside the loop is `xs[i]`, `len(xs)` or `xs = col.set(xs, i, v)` /
    /// `xs[i] = v` of a scalar: then nothing in the loop can share it,
    /// resize it or replace it. A written list is made the sole owner of
    /// its buffer once, here, instead of checked at every write; a copy
    /// made a little early is invisible under value semantics.
    fn hoist(&mut self, parts: &[&Expr]) -> Vec<VarId> {
        let mut uses: HashMap<VarId, (bool, bool)> = HashMap::new();
        for p in parts {
            scan(p, &mut uses);
        }
        let mut written = HashMap::new();
        for p in parts {
            writes(p, &mut written);
        }
        // A list of heap values is kept in locals only when the loop never
        // writes it (a write would drop an element's count).
        let mut chosen: Vec<VarId> = uses
            .into_iter()
            .filter(|(v, (bad, _))| {
                !bad && !self.hoisted.contains_key(v)
                    && matches!(&self.inst.vars[*v], Ty::List(e) if !e.is_heap() || !written.contains_key(v))
            })
            .map(|(v, _)| v)
            .collect();
        chosen.sort();
        for &v in &chosen {
            let bytes = is_bytes(&self.inst.vars[v]);
            if written.contains_key(&v) {
                let own = if bytes { "ol_blist_own" } else { "ol_list_own" };
                self.emit(format!("v{v} = {own}(v{v});"));
            }
            self.tmp += 1;
            let (d, n) = (format!("hd{}", self.tmp), format!("hn{}", self.tmp));
            if bytes {
                self.emit(format!("uint8_t *{d} = (uint8_t *)v{v}->data;"));
            } else {
                self.emit(format!("ol_slot *{d} = v{v}->data;"));
            }
            self.emit(format!("const int64_t {n} = v{v}->len;"));
            if self.list_of_lists(v) {
                // The shortest row's length, worked out the first time a
                // loop asks for it and kept while the list is held (see
                // `ol_rows_min`).
                let m = format!("hm{}", self.tmp);
                self.emit(format!("int64_t {m} = -1;"));
                self.row_min.insert(v, m);
            }
            self.hoisted.insert(v, (d, n));
        }
        chosen
    }

    fn unhoist(&mut self, vs: Vec<VarId>) {
        for v in vs {
            self.hoisted.remove(&v);
            self.row_min.remove(&v);
        }
    }

    fn ty(&self, e: &Expr) -> Ty {
        if let Some((t, _)) = self.over.get(&e.id) {
            return t.clone();
        }
        self.inst.exprs[e.id].clone()
    }

    /// A line of C. One that closes a block first makes the checks of the
    /// values still pending from inside it, whose names end there.
    fn emit(&mut self, s: impl AsRef<str>) {
        if s.as_ref().starts_with('}') {
            let outer = self.depth;
            if self.pending.iter().any(|p| p.depth > outer) {
                self.depth += 1;
                self.flush_where(|p| p.depth > outer);
                self.depth -= 1;
            }
        }
        self.emit_raw(s);
    }

    fn emit_raw(&mut self, s: impl AsRef<str>) {
        self.body.push_str(&line_mark(self.line));
        for _ in 0..self.depth {
            self.body.push_str("    ");
        }
        self.body.push_str(s.as_ref());
        self.body.push('\n');
    }

    fn temp(&mut self, ty: &Ty, init: &str) -> String {
        self.tmp += 1;
        let name = format!("t{}", self.tmp);
        self.emit(format!("{} {} = {};", cty(ty), name, init));
        name
    }

    fn place(&self, p: Place) -> (String, Ty) {
        match p {
            Place::Local(v) => (format!("v{v}"), self.inst.vars[v].clone()),
            Place::Global(g) => (format!("g{g}"), self.g.t.globals[g].clone()),
        }
    }

    /// The value as an owned count (a borrowed one gets a retain).
    fn own_str(&self, v: &V, ty: &Ty) -> String {
        if ty.is_heap() && !v.owned {
            format!("(({}){})", cty(ty), format_args!("ol_retain({})", v.c))
        } else {
            v.c.clone()
        }
    }

    /// The value as an owned value of kind `to`: a kind becomes the `Opt`
    /// of it (or `()` the empty one) where the place holds either.
    fn conv(&self, v: &V, from: &Ty, to: &Ty) -> String {
        match to {
            // A value of one kind stored where several may be: wrapped.
            Ty::Dyn(tms) => match from {
                Ty::Dyn(fms) => {
                    // a kind the box holds that the place knows by another
                    // number (a List<()> where a List<Int> goes): renumbered
                    let moved: Vec<(i32, i32)> = fms
                        .iter()
                        .filter_map(|m| {
                            let (a, b) = (dyn_tag(m)?, dyn_tag(&member_for(tms, m))?);
                            (a != b).then_some((a, b))
                        })
                        .collect();
                    let c = self.own_str(v, to);
                    if moved.is_empty() {
                        c
                    } else {
                        let (xs, ys): (Vec<String>, Vec<String>) = moved
                            .iter()
                            .map(|(a, b)| (a.to_string(), b.to_string()))
                            .unzip();
                        format!(
                            "ol_dyn_retag({c}, {}, (const int32_t[]){{{}}}, (const int32_t[]){{{}}})",
                            moved.len(),
                            xs.join(", "),
                            ys.join(", ")
                        )
                    }
                }
                Ty::Unit | Ty::Bot => "NULL".to_string(),
                Ty::Opt(inner) => {
                    let cls = dyn_tag(&member_for(tms, inner)).unwrap_or(0);
                    if inner.is_heap() {
                        format!("ol_dyn_of_ptr({cls}, {})", self.own_str(v, from))
                    } else {
                        format!("ol_dyn_of_opt({cls}, {})", v.c)
                    }
                }
                t => {
                    let cls = dyn_tag(&member_for(tms, t)).unwrap_or(0);
                    let c = self.own_str(v, t);
                    format!(
                        "ol_dyn_new({cls}, {}, {})",
                        t.is_heap() as i32,
                        slot_make(t, &c)
                    )
                }
            },
            Ty::Opt(inner) if !inner.is_heap() => match from {
                Ty::Opt(_) => v.c.clone(),
                Ty::Unit | Ty::Bot => "((ol_opt){0})".to_string(),
                _ => format!("((ol_opt){{1, {}}})", slot_make(from, &v.c)),
            },
            Ty::Opt(_) if matches!(from, Ty::Unit | Ty::Bot) => "NULL".to_string(),
            _ => self.own_str(v, to),
        }
    }

    /// For a binary operation on a value that may be `()`: raise olang's
    /// type error when it is, and give the value itself.
    fn unwrap_pair(&mut self, op: &str, x: V, at: &Ty, y: V, bt: &Ty, ln: Where) -> (V, V) {
        let part = |v: &V, t: &Ty| -> (Option<String>, String, String) {
            match t {
                Ty::Opt(inner) => {
                    let (h, val) = opt_parts(inner, &v.c);
                    let name = format!("({h} ? \"{}\" : \"Unit\")", inner.type_name());
                    (Some(h), val, name)
                }
                other => (None, v.c.clone(), format!("\"{}\"", other.type_name())),
            }
        };
        let (ha, va, na) = part(&x, at);
        let (hb, vb, nb) = part(&y, bt);
        let cond: Vec<String> = [ha, hb]
            .into_iter()
            .flatten()
            .map(|h| format!("!{h}"))
            .collect();
        if !cond.is_empty() {
            self.emit(format!(
                "if (OL_UNLIKELY({})) {{ OL_AT({ln}); ol_fail_binop(\"{op}\", {na}, {nb}); }}",
                cond.join(" || ")
            ));
        }
        (
            V {
                c: va,
                owned: x.owned,
                chk: None,
                deps: Vec::new(),
            },
            V {
                c: vb,
                owned: y.owned,
                chk: None,
                deps: Vec::new(),
            },
        )
    }

    fn unwrap_one(&mut self, op: &str, x: V, at: &Ty, ln: Where) -> V {
        let Ty::Opt(inner) = at else {
            return x;
        };
        let x = self.spill(x, at);
        let (h, val) = opt_parts(inner, &x.c);
        self.emit(format!(
            "if (OL_UNLIKELY(!{h})) {{ OL_AT({ln}); ol_fail_unop(\"{op}\", \"Unit\"); }}"
        ));
        V::plain(val)
    }

    /// Drop a value nothing uses, evaluating it for its checks.
    fn discard(&self, v: V, out: &mut String) {
        if v.owned {
            let _ = writeln!(out, "    ol_release({});", v.c);
        }
    }

    fn drop_v(&mut self, v: &V) {
        if v.owned {
            self.emit(format!("ol_release({});", v.c));
        }
    }

    /// From here the C is for `line` (0: for the line it was). Gives back
    /// the line before, to return to.
    fn at_line(&mut self, line: u32) -> u32 {
        let outer = self.line;
        if line > 0 {
            self.line = line;
        }
        outer
    }

    fn statement(&mut self, e: &Expr) {
        let outer = self.at_line(first_line(e));
        self.statement_here(e);
        self.line = outer;
    }

    fn statement_here(&mut self, e: &Expr) {
        let v = self.ex(e);
        if v.owned {
            self.emit(format!("ol_release({});", v.c));
        } else if !is_trivial(&v.c) {
            self.emit(format!("(void)({});", v.c));
        }
    }

    /// An expression's value, checked: a Float is finite.
    fn ex(&mut self, e: &Expr) -> V {
        let outer = self.at_line(first_line(e));
        let v = self.ex_here(e);
        self.line = outer;
        v
    }

    fn ex_here(&mut self, e: &Expr) -> V {
        if let Some((_, Some(v))) = self.over.get(&e.id) {
            return v.clone();
        }
        if self.inst.splits.contains_key(&e.id) && !self.over.contains_key(&e.id) {
            return self.split(e);
        }
        let v = self.ex_raw(e);
        self.force(v)
    }

    /// Floats are checked where they leave arithmetic, not at every
    /// operation. A non-finite result of `+`, `-`, `*` or the numerator of
    /// `/` stays non-finite through any further `+`, `-`, `*`, so checking
    /// the value an arithmetic tree hands on catches every overflow inside
    /// it; only when that check fails is the tree recomputed with each
    /// operation checked in olang's order, which raises the error olang
    /// raises, at its operation. The hot path pays one compare per tree
    /// instead of one per operation.
    ///
    /// The same holds across statements: a Float local stored from such a
    /// tree is left pending (see `Pend`), and a value computed from it by
    /// `+ - *` carries it in `deps`, so one check here covers them too.
    /// On failure the pending values are recomputed first, oldest first,
    /// since olang would have stopped at the earliest of them.
    fn force(&mut self, v: V) -> V {
        if v.chk.is_none() && v.deps.is_empty() {
            return v;
        }
        let c = if is_trivial(&v.c) {
            v.c
        } else {
            self.temp(&Ty::Float, &v.c)
        };
        let mut lines = self.recompute_pending();
        if let Some(chk) = &v.chk {
            lines.extend(chk.stmts.iter().cloned());
            lines.push(format!("(void){};", chk.name));
        }
        self.cold(
            &format!("!(__builtin_fabs({c}) <= {FLOAT_MAX})"),
            &lines,
            true,
        );
        self.pending.retain(|p| !v.deps.contains(&p.id));
        V::plain(c)
    }

    /// `if (cond) { lines }`, the block olang never takes.
    fn cold(&mut self, cond: &str, lines: &[String], fails: bool) {
        self.emit_raw(format!("if (OL_UNLIKELY({cond})) {{"));
        self.depth += 1;
        for l in lines {
            self.emit_raw(l);
        }
        if fails {
            self.emit_raw("ol_fail_fover(\"arithmetic\");");
        }
        self.depth -= 1;
        self.emit_raw("}");
    }

    /// Every pending value's checked recomputation, oldest first: the first
    /// that is not finite raises olang's error at its operation.
    fn recompute_pending(&self) -> Vec<String> {
        self.pending
            .iter()
            .flat_map(|p| p.stmts.iter().cloned())
            .collect()
    }

    /// Check the pending values `pick` chooses, now. A value another chosen
    /// one was computed from is covered by that one's check.
    fn flush_where(&mut self, pick: impl Fn(&Pend) -> bool) {
        let chosen: Vec<usize> = self
            .pending
            .iter()
            .filter(|p| pick(p))
            .map(|p| p.id)
            .collect();
        if chosen.is_empty() {
            return;
        }
        let covered: Vec<usize> = self
            .pending
            .iter()
            .filter(|p| chosen.contains(&p.id))
            .flat_map(|p| p.deps.iter().copied())
            .collect();
        let cond = self
            .pending
            .iter()
            .filter(|p| chosen.contains(&p.id) && !covered.contains(&p.id))
            .map(|p| format!("!(__builtin_fabs(v{}) <= {FLOAT_MAX})", p.var))
            .collect::<Vec<_>>()
            .join(" || ");
        let lines = self.recompute_pending();
        self.pending
            .retain(|p| !chosen.contains(&p.id) && !covered.contains(&p.id));
        self.cold(&cond, &lines, true);
    }

    /// An index, guarded: out of range, the pending checks come first.
    /// The values an Int expression can have, as far as its shape proves:
    /// literals, the variable of a counted loop (bounded by its range),
    /// `len`, and `+ - * / %` of those. Anything else is all of Int. A
    /// checked operation that would leave Int fails, so its value is
    /// always inside Int.
    fn int_range(&self, e: &Expr) -> Range {
        if self.ty(e) != Ty::Int {
            return FULL;
        }
        match &e.kind {
            K::Int(n) => (*n as i128, *n as i128),
            K::Read(Place::Local(v)) => self.ranges.get(v).copied().unwrap_or(FULL),
            K::Builtin(Builtin::Len, _) => (0, i64::MAX as i128),
            K::Bin(op @ (Op::Add | Op::Sub), a, b) => {
                clamp_i64(range_op(*op, self.int_range(a), self.int_range(b)))
            }
            K::Bin(Op::Mul, a, b) => {
                let (ra, rb) = (self.int_range(a), self.int_range(b));
                let r = clamp_i64(range_op(Op::Mul, ra, rb));
                // A product with a constant is one of its multiples.
                match constant_of(rb).or(constant_of(ra)) {
                    Some(k) if k != 0 => {
                        let (lo, hi) = mul_range(k);
                        let (lo, hi) = ((lo * k).min(hi * k), (lo * k).max(hi * k));
                        (r.0.max(lo), r.1.min(hi))
                    }
                    _ => r,
                }
            }
            K::Bin(Op::Div, a, b) => match constant_of(self.int_range(b)) {
                // Truncating division by a positive constant keeps order.
                Some(k) if k > 0 => {
                    let ra = self.int_range(a);
                    (ra.0 / k, ra.1 / k)
                }
                _ => FULL,
            },
            K::Bin(Op::Mod, a, b) => match constant_of(self.int_range(b)) {
                // C's remainder: smaller than the divisor, the dividend's sign.
                Some(k) if k != 0 => {
                    let m = k.abs() - 1;
                    let ra = self.int_range(a);
                    (
                        if ra.0 >= 0 { 0 } else { -m },
                        if ra.1 <= 0 { 0 } else { m },
                    )
                }
                _ => FULL,
            },
            _ => FULL,
        }
    }

    /// The range of a counted loop's variable from its bounds' ranges:
    /// it starts at `start` and stays below `end` (or at most `end`).
    fn loop_range(&self, start: &Expr, end: &Expr, inclusive: bool) -> Range {
        let (s, e) = (self.int_range(start), self.int_range(end));
        (s.0, if inclusive { e.1 } else { e.1 - 1 })
    }

    /// A list a counted loop's proof can lean on: its buffer and length
    /// as C expressions, and whether it may be `()` (an `Opt` list). A
    /// list qualifies when nothing in the loop can resize or replace it:
    /// it is held in locals, or the loop only indexes it and takes its
    /// length.
    fn steady_list(
        &self,
        l: VarId,
        uses: &HashMap<VarId, (bool, bool)>,
        written: &HashMap<VarId, ()>,
    ) -> Option<(String, String, bool)> {
        if let Some((d, n)) = self.hoisted.get(&l) {
            return Some((d.clone(), n.clone(), false));
        }
        let clean = uses.get(&l).is_some_and(|u| !u.0) && !written.contains_key(&l);
        match &self.inst.vars[l] {
            Ty::List(_) if clean => Some((format!("v{l}->data"), format!("v{l}->len"), false)),
            Ty::Opt(t) if clean && matches!(**t, Ty::List(_)) => {
                Some((format!("v{l}->data"), format!("v{l}->len"), true))
            }
            _ => None,
        }
    }

    /// Whether `l` is a list whose items are lists (never `()`).
    fn list_of_lists(&self, l: VarId) -> bool {
        matches!(self.inst.vars[l].base(), Ty::List(e) if matches!(**e, Ty::List(_)))
    }

    /// The indexes by `var` a counted loop can prove in bounds before it
    /// starts, each with the test that proves it (`start >= 0` aside):
    /// `xs[var]`, `rows[j][var]` (the row is fixed in the loop) and
    /// `rows[var][j]` (`j` below the shortest row), where `j` is the
    /// variable of an enclosing counted loop. The shortest row takes a walk
    /// over the list, so the last is tried only in a loop that always runs
    /// to its end: one that may leave early could do less work than that.
    fn counted_shapes(
        &self,
        var: VarId,
        body: &Expr,
        s: &str,
        en: &str,
        inclusive: bool,
    ) -> Vec<(Shape, String)> {
        let mut found = Vec::new();
        shapes_indexed(body, var, &mut found);
        found.sort();
        found.dedup();
        let mut uses = HashMap::new();
        scan(body, &mut uses);
        let mut written = HashMap::new();
        writes(body, &mut written);
        let within = if inclusive { "<" } else { "<=" };
        let mut out = Vec::new();
        for shape in found {
            if self.proven.contains(&(shape, var)) {
                continue;
            }
            let test = match shape {
                Shape::Flat(l) => {
                    let Some((_, n, may_unit)) = self.steady_list(l, &uses, &written) else {
                        continue;
                    };
                    format!(
                        "{}{en} {within} {n}",
                        if may_unit {
                            format!("v{l} && ")
                        } else {
                            String::new()
                        }
                    )
                }
                Shape::Row(a, j) => {
                    if !self.ranges.contains_key(&j) || !self.list_of_lists(a) {
                        continue;
                    }
                    let Some((d, n, may_unit)) = self.steady_list(a, &uses, &written) else {
                        continue;
                    };
                    format!(
                        "{}(uint64_t)v{j} < (uint64_t){n} && {en} {within} ((ol_list *){d}[v{j}].p)->len",
                        if may_unit {
                            format!("v{a} && ")
                        } else {
                            String::new()
                        }
                    )
                }
                Shape::Col(b, j) => {
                    if !self.ranges.contains_key(&j) || !self.list_of_lists(b) || leaves_early(body)
                    {
                        continue;
                    }
                    let (Some((d, n)), Some(m)) = (self.hoisted.get(&b), self.row_min.get(&b))
                    else {
                        continue;
                    };
                    format!(
                        "{en} {within} {n} && v{j} >= 0 && v{j} < ol_rows_min({d}, {n}, {en} - {s}, &{m})"
                    )
                }
            };
            out.push((shape, test));
        }
        out
    }

    /// `for var in start..end { body }`, written once or, when it indexes
    /// lists by `var` in a shape `counted_shapes` knows, twice: a copy for
    /// when `start >= 0` and every such index stays within its list,
    /// where those indexes cannot fail and go unchecked, and the checked
    /// copy for any other case. The test runs once per entry to the loop;
    /// the checks it replaces ran once per iteration.
    fn counted_loop(
        &mut self,
        var: VarId,
        start: &Expr,
        end: &Expr,
        s: &str,
        en: &str,
        inclusive: bool,
        body: &Expr,
    ) {
        let range = self.loop_range(start, end, inclusive);
        self.ranges.insert(var, range);
        let shapes = if self.checked_copy {
            Vec::new()
        } else {
            self.counted_shapes(var, body, s, en, inclusive)
        };
        if shapes.is_empty() {
            self.for_range_loop(var, s, en, inclusive, body);
        } else {
            // Both copies start with nothing pending, so each leaves the
            // same state behind.
            self.flush_all();
            let mut test = format!("{s} >= 0");
            for (_, t) in &shapes {
                test.push_str(" && ");
                test.push_str(t);
            }
            self.emit(format!("if ({test}) {{"));
            self.depth += 1;
            for (shape, _) in &shapes {
                self.proven.insert((*shape, var));
            }
            self.for_range_loop(var, s, en, inclusive, body);
            for (shape, _) in &shapes {
                self.proven.remove(&(*shape, var));
            }
            self.depth -= 1;
            self.emit("} else {");
            self.depth += 1;
            // The checked copy runs only when some index will fail or
            // the loop leaves early; loops inside it are not copied again,
            // so the code grows linearly with nesting.
            self.checked_copy = true;
            self.for_range_loop(var, s, en, inclusive, body);
            self.checked_copy = false;
            self.depth -= 1;
            self.emit("}");
        }
        self.ranges.remove(&var);
    }

    fn while_loop(&mut self, c: &Expr, body: &Expr) {
        self.emit("for (;;) {");
        self.depth += 1;
        let cv = self.cond(c, Where(c.line));
        self.emit(format!("if (!({})) break;", cv.c));
        self.statement(body);
        self.depth -= 1;
        self.emit("}");
    }

    fn for_range_loop(&mut self, var: VarId, s: &str, en: &str, inclusive: bool, body: &Expr) {
        if inclusive {
            self.tmp += 1;
            let k = format!("k{}", self.tmp);
            self.emit(format!(
                "for (int64_t {k} = {s}, {k}_done = ({s} > {en}); !{k}_done; {k}_done = ({k} == {en}), {k} = (int64_t)((uint64_t){k} + 1)) {{"
            ));
            self.depth += 1;
            self.emit(format!("v{var} = {k};"));
        } else {
            self.emit(format!("for (v{var} = {s}; v{var} < {en}; v{var}++) {{"));
            self.depth += 1;
        }
        self.statement(body);
        self.depth -= 1;
        self.emit("}");
    }

    /// A list's buffer, as the C code reaches it inside a loop that
    /// proved an index into it.
    fn list_data(&self, l: VarId) -> String {
        match self.hoisted.get(&l) {
            Some((d, _)) => d.clone(),
            None if is_bytes(&self.inst.vars[l]) => format!("((const uint8_t *)v{l}->data)"),
            None => format!("v{l}->data"),
        }
    }

    /// `o[index]` read straight from the buffer, where the counted loop
    /// being written proved it in bounds.
    fn proven_read(&self, o: &Expr, index: &Expr) -> Option<String> {
        let local = |e: &Expr| match e.kind {
            K::Read(Place::Local(v)) => Some(v),
            _ => None,
        };
        let i = local(index)?;
        if let Some(l) = local(o) {
            return self
                .proven
                .contains(&(Shape::Flat(l), i))
                .then(|| format!("{}[v{i}]", self.list_data(l)));
        }
        let K::Index(rows, inner) = &o.kind else {
            return None;
        };
        let (r, k) = (local(rows)?, local(inner)?);
        let row = format!("((ol_list *){}[v{k}].p)->data[v{i}]", self.list_data(r));
        if self.proven.contains(&(Shape::Row(r, k), i))
            || self.proven.contains(&(Shape::Col(r, i), k))
        {
            return Some(row);
        }
        None
    }

    /// `xs[i] = v` straight into the buffer held in locals, where the
    /// counted loop being written proved `i` in bounds.
    fn proven_slot(&self, list: Place, index: &Expr) -> Option<String> {
        let (Place::Local(l), K::Read(Place::Local(i))) = (list, &index.kind) else {
            return None;
        };
        if !self.proven.contains(&(Shape::Flat(l), *i)) {
            return None;
        }
        Some(format!("{}[v{i}]", self.hoisted.get(&l)?.0))
    }

    fn guarded_index(&mut self, iv: V, len: &str) -> V {
        if self.pending.is_empty() {
            return iv;
        }
        let iv = self.spill(iv, &Ty::Int);
        self.guard(&format!("(uint64_t)({}) >= (uint64_t)({len})", iv.c));
        iv
    }

    fn flush_all(&mut self) {
        self.flush_where(|_| true);
    }

    /// Before an operation that fails when `cond` holds: a pending value
    /// that is not finite fails first, as it did first in olang.
    fn guard(&mut self, cond: &str) {
        if self.pending.is_empty() {
            return;
        }
        let lines = self.recompute_pending();
        self.cold(cond, &lines, false);
    }

    /// Whether `e` can be emitted with Float checks still pending: it
    /// neither fails nor shows anything except through what it guards
    /// itself, and it writes no place a pending value reads unchecked.
    fn transparent(&self, e: &Expr) -> bool {
        let num = |t: Ty| matches!(t, Ty::Int | Ty::Float);
        match &e.kind {
            K::Int(_)
            | K::Float(_)
            | K::Bool(_)
            | K::Str(_)
            | K::Unit
            | K::Read(_)
            | K::Block(_)
            | K::Check(..)
            | K::ListSet { .. } => true,
            K::Bin(Op::Add | Op::Sub | Op::Mul | Op::Div, a, b) => {
                self.ty(e) == Ty::Float && num(self.ty(a)) && num(self.ty(b))
            }
            K::Neg(a) => self.ty(e) == Ty::Float && self.ty(a) == Ty::Float,
            K::Store(Place::Local(v), x) => {
                let vt = &self.inst.vars[*v];
                matches!(vt, Ty::Float | Ty::Int | Ty::Bool) && self.ty(x) == *vt
            }
            K::Index(o, _) => matches!(self.ty(o), Ty::List(_)),
            // A scalar field of a record a variable holds: a plain read.
            K::Field(o, name) => {
                matches!(o.kind, K::Read(_))
                    && matches!(self.ty(e), Ty::Int | Ty::Float | Ty::Bool)
                    && matches!(self.ty(o), Ty::Rec(fs) if field_index(&fs, name).is_some())
            }
            _ => false,
        }
    }

    /// `o[i] ?? b` on a list, whose items are `at`s: the item, or `b` when
    /// there is none at `i` or it is `()`.
    fn item_or(&mut self, o: &Expr, i: &Expr, at: &Ty, b: &Expr, ty: &Ty, ln: Where) -> V {
        let ot = self.ty(o);
        let ov = self.ex(o);
        let ov = self.spill(ov, &ot);
        let iv = self.ex(i);
        let iv = self.spill(iv, &Ty::Int);
        self.flush_all();
        // A list that may be `()`: olang's type error when it is.
        if matches!(ot, Ty::Opt(_)) {
            self.emit(format!(
                "if (OL_UNLIKELY(!{})) {{ OL_AT({ln}); ol_fail_type(\"Only lists, tuples, and strings can be indexed\"); }}",
                ov.c
            ));
        }
        let r = self.temp(ty, zero(ty));
        let found = self.temp(&Ty::Bool, "false");
        let (inner, may_be_unit) = match at {
            Ty::Opt(inner) => ((**inner).clone(), true),
            other => (other.clone(), false),
        };
        if !matches!(inner, Ty::Unit | Ty::Bot) {
            self.emit(format!(
                "if ((uint64_t)({}) < (uint64_t){}->len) {{",
                iv.c, ov.c
            ));
            self.depth += 1;
            let x = if is_bytes(ot.base()) {
                format!("ol_blist_get({}, {}, {ln})", ov.c, iv.c)
            } else {
                slot_read(at, &format!("ol_list_get({}, {}, {ln})", ov.c, iv.c))
            };
            let x = self.temp(at, &x);
            let (there, val) = if may_be_unit {
                opt_parts(&inner, &x)
            } else {
                ("true".to_string(), x)
            };
            let c = self.conv(&V::plain(val), &inner, ty);
            self.emit(format!("if ({there}) {{ {r} = {c}; {found} = true; }}"));
            self.depth -= 1;
            self.emit("}");
        }
        self.drop_v(&ov);
        self.emit(format!("if (!{found}) {{"));
        self.depth += 1;
        let bt = self.ty(b);
        let bv = self.ex(b);
        if bt != Ty::Bot {
            let c = self.conv(&bv, &bt, ty);
            self.emit(format!("{r} = {c};"));
        }
        self.depth -= 1;
        self.emit("}");
        V::new(r, ty.is_heap())
    }

    fn ex_raw(&mut self, e: &Expr) -> V {
        if !self.pending.is_empty() && !self.transparent(e) {
            self.flush_all();
        }
        let ty = self.ty(e);
        let ln = Where(e.line);
        match &e.kind {
            K::Int(n) => V::plain(if *n == i64::MIN {
                "INT64_MIN".to_string()
            } else {
                format!("INT64_C({n})")
            }),
            K::Float(f) => V::plain(float_lit(*f)),
            K::Bool(b) => V::plain(if *b { "true" } else { "false" }),
            K::Str(s) => {
                let l = self.g.lit(s);
                V::plain(l)
            }
            K::Unit => V::plain("0"),
            K::Break => {
                self.emit("break;");
                V::plain("0")
            }
            K::Continue => {
                self.emit("continue;");
                V::plain("0")
            }
            K::Read(Place::Local(var))
                if self.own_var == Some(*var) && self.marks.contains(&e.id) =>
            {
                self.moving = Some(*var);
                V::new(format!("v{var}"), true)
            }
            K::Read(p) => {
                let mut v = V::plain(self.place(*p).0);
                if let Place::Local(var) = p
                    && let Some(q) = self.pending.iter().rev().find(|q| q.var == *var)
                {
                    v.deps = std::iter::once(q.id)
                        .chain(q.deps.iter().copied())
                        .collect();
                }
                v
            }
            K::Check(v, d, name) => {
                let vt = self.ty(v);
                let x = self.ex(v);
                let Ty::Dyn(ms) = &vt else {
                    return x;
                };
                let x = self.spill(x, &vt);
                let test = dyn_fits(d, ms, &x.c);
                self.emit(format!(
                    "if (OL_UNLIKELY(!({test}))) {{ OL_AT({ln}); ol_fail_decl(\"let binding '{name}'\", \"{}\", ol_dyn_name({})); }}",
                    d.name(),
                    x.c
                ));
                if let Ty::Dyn(_) = ty {
                    return x;
                }
                let val = V::plain(slot_read(&ty, &format!("{}->f[0]", x.c)));
                let c = self.own_str(&val, &ty);
                let r = self.temp(&ty, &c);
                self.drop_v(&x);
                V::new(r, ty.is_heap())
            }
            K::Store(p, v) => {
                self.store(*p, v);
                V::plain("0")
            }
            K::ListSet {
                place,
                index,
                value,
                subscript,
            } => {
                if self.hand_over(*place, index, value, *subscript, ln) {
                    return V::plain("0");
                }
                let (name, pty) = self.place(*place);
                let et = elem(&pty);
                let i = self.ex(index);
                let i = self.spill(i, &Ty::Int);
                let val = self.ex(value);
                let vt = self.ty(value);
                if vt == Ty::Bot || self.ty(index) == Ty::Bot {
                    return V::plain("0");
                }
                let vc = self.conv(&val, &vt, &et);
                let vc = self.spill(V::plain(vc), &et);
                self.flush_all();
                if let Some(slot) = self.proven_slot(*place, index) {
                    let stored = if et == Ty::Bit {
                        format!("(uint8_t)({})", vc.c)
                    } else {
                        slot_make(&et, &vc.c)
                    };
                    self.emit(format!("{slot} = {stored};"));
                    return V::plain("0");
                }
                if et == Ty::Bit {
                    if let Some((d, n)) = self.hoisted_of(*place) {
                        self.emit(format!(
                            "ol_byte_put({d}, {n}, {}, {}, {subscript}, {ln});",
                            i.c, vc.c
                        ));
                    } else {
                        self.emit(format!("{name} = ol_blist_own({name});"));
                        self.emit(format!(
                            "ol_blist_put({name}, {}, {}, {subscript}, {ln});",
                            i.c, vc.c
                        ));
                    }
                    return V::plain("0");
                }
                if let Some((d, n)) = self.hoisted_of(*place) {
                    self.emit(format!(
                        "ol_slot_put({d}, {n}, {}, {}, {subscript}, {ln});",
                        i.c,
                        slot_make(&et, &vc.c)
                    ));
                    return V::plain("0");
                }
                self.emit(format!("{name} = ol_list_own({name});"));
                if et.is_heap() {
                    self.emit(format!("{name}->heap = 1;"));
                }
                self.emit(format!(
                    "ol_list_put({name}, {}, {}, {subscript}, {ln});",
                    i.c,
                    slot_make(&et, &vc.c)
                ));
                V::plain("0")
            }
            K::Block(items) => {
                let mut last = V::plain("0");
                for (k, it) in items.iter().enumerate() {
                    if k + 1 == items.len() {
                        last = self.ex(it);
                    } else {
                        self.statement(it);
                    }
                }
                last
            }
            K::If {
                cond,
                then,
                els,
                valued,
            } => {
                let c = self.cond(cond, ln);
                let c = self.spill(c, &Ty::Bool);
                let want = *valued && !matches!(ty, Ty::Unit | Ty::Bot);
                let r = if want {
                    Some(self.temp(&ty, zero(&ty)))
                } else {
                    None
                };
                self.emit(format!("if ({}) {{", c.c));
                self.branch(then, r.as_deref(), &ty);
                if let Some(x) = els {
                    self.emit("} else {");
                    self.branch(x, r.as_deref(), &ty);
                }
                self.emit("}");
                match r {
                    Some(r) => V::new(r, ty.is_heap()),
                    None => V::plain("0"),
                }
            }
            K::While(c, body) => {
                let h = self.hoist(&[c, body]);
                if !self.region(&Loop::While(c, body), |fg, _| fg.while_loop(c, body)) {
                    self.while_loop(c, body);
                }
                self.unhoist(h);
                V::plain("0")
            }
            K::Loop(body) => {
                let h = self.hoist(&[body]);
                self.emit("for (;;) {");
                self.depth += 1;
                self.statement(body);
                self.depth -= 1;
                self.emit("}");
                self.unhoist(h);
                V::plain("0")
            }
            K::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
            } => {
                let s = self.ex(start);
                let s = self.spill(s, &Ty::Int);
                let en = self.ex(end);
                // The range is made once: a body that assigns a variable its
                // end reads does not move the end.
                let en = if stores_read(body, end) {
                    V::plain(self.temp(&Ty::Int, &en.c))
                } else {
                    self.spill(en, &Ty::Int)
                };
                let h = self.hoist(&[body]);
                let (s, en) = (s.c.as_str(), en.c.as_str());
                let this = Loop::For {
                    var: *var,
                    start,
                    end,
                    s,
                    en,
                    inclusive: *inclusive,
                    body,
                };
                let done = self.region(&this, |fg, from| {
                    fg.counted_loop(*var, start, end, from.unwrap_or(s), en, *inclusive, body)
                });
                if !done {
                    self.counted_loop(*var, start, end, s, en, *inclusive, body);
                }
                self.unhoist(h);
                V::plain("0")
            }
            K::ForList { var, list, body } => {
                let lt = self.ty(list);
                let lv = self.ex(list);
                if lt == Ty::Bot {
                    return V::plain("0");
                }
                // A string goes by its characters, a tuple by its items.
                let (lt, lv) = if lt == Ty::Str {
                    let st = Ty::List(Box::new(Ty::Str));
                    let c = self.temp(&st, &format!("ol_str_chars({})", lv.c));
                    self.drop_v(&lv);
                    (st, V::new(c, true))
                } else if let Ty::Tuple(ts) = &lt {
                    let et = ts[0].clone();
                    let st = Ty::List(Box::new(et.clone()));
                    let tv = self.spill(lv, &lt);
                    let c = self.temp(
                        &st,
                        &format!("ol_list_new({}, {})", ts.len(), et.is_heap() as i32),
                    );
                    for k in 0..ts.len() {
                        let item = format!("{}->f[{k}]", tv.c);
                        let item = if et.is_heap() {
                            format!("((ol_slot){{.p = ol_retain({item}.p)}})")
                        } else {
                            item
                        };
                        self.emit(format!("ol_list_push({c}, {item});"));
                    }
                    self.drop_v(&tv);
                    (st, V::new(c, true))
                } else {
                    (lt, lv)
                };
                let owned = self.own_str(&lv, &lt);
                let l = self.temp(&lt, &owned);
                if matches!(lt, Ty::Opt(_)) {
                    self.emit(format!(
                        "if (OL_UNLIKELY(!{l})) {{ OL_AT({ln}); ol_fail_type(\"cannot iterate over a Unit\"); }}"
                    ));
                }
                let et = elem(lt.base());
                self.held.push(l.clone());
                let h = self.hoist(&[body]);
                self.tmp += 1;
                let k = format!("k{}", self.tmp);
                self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                self.depth += 1;
                let x = if et == Ty::Bit {
                    format!("(int64_t)((const uint8_t *){l}->data)[{k}]")
                } else {
                    slot_read(&et, &format!("{l}->data[{k}]"))
                };
                let vt = self.inst.vars[*var].clone();
                if vt != et && vt.is_heap() {
                    // the item variable holds several kinds
                    let c = self.conv(&V::plain(x.clone()), &et, &vt);
                    self.emit(format!(
                        "{{ {t} old = v{var}; v{var} = {c}; ol_release(old); }}",
                        t = cty(&vt)
                    ));
                } else if et.is_heap() {
                    self.emit(format!(
                        "{{ {t} old = v{var}; v{var} = ({t})ol_retain({x}); ol_release(old); }}",
                        t = cty(&et)
                    ));
                } else {
                    self.emit(format!("v{var} = {x};"));
                }
                self.statement(body);
                self.depth -= 1;
                self.emit("}");
                self.held.pop();
                self.unhoist(h);
                self.emit(format!("ol_release({l});"));
                V::plain("0")
            }
            K::MapRange {
                var,
                start,
                end,
                inclusive,
                body,
                located,
            } => {
                let s = self.ex(start);
                let s = self.spill(s, &Ty::Int);
                let en = self.ex(end);
                let en = self.spill(en, &Ty::Int);
                let et = elem(&ty);
                let heap = et.is_heap() as i32;
                let n = self.temp(&Ty::Int, "0");
                let hi = if *inclusive {
                    format!("{} + 1", en.c)
                } else {
                    en.c.clone()
                };
                self.emit(format!(
                    "if ({} < {hi}) {n} = (int64_t)((uint64_t)({hi}) - (uint64_t){});",
                    s.c, s.c
                ));
                let new = if et == Ty::Bit {
                    format!("ol_blist_new({n})")
                } else {
                    format!("ol_list_new({n}, {heap})")
                };
                let l = self.temp(&ty, &new);
                let h = self.hoist(&[body]);
                let range = self.loop_range(start, end, *inclusive);
                self.ranges.insert(*var, range);
                // The lambda has no C function, but errors inside it find
                // its frame as a call's, one deeper than this one. Nothing
                // in the loop writes at that depth, so it is noted once.
                if self.inst.func.is_some() {
                    self.emit(format!(
                        "if (OL_UNLIKELY(d_ >= OL_MAX_DEPTH - 1 && {n})) {{ OL_AT({ln}); ol_fail_depth(); }}"
                    ));
                }
                self.tmp += 1;
                let lambda_depth = format!("d{}_", self.tmp);
                self.emit(format!("const int64_t {lambda_depth} = d_ + 1;"));
                self.note_call(0, ln);
                // a lambda in a file other than the entry is named with it
                let inline = match self.g.p.file_of(ln.0).0 {
                    0 => "ol_fn_inline".to_string(),
                    k => format!("ol_fn_inline_f{k}"),
                };
                self.emit(format!(
                    "ol_frames[{lambda_depth}] = &{inline}[{}];",
                    *located as i32
                ));
                if !located && self.located() {
                    self.emit(format!(
                        "ol_site[{lambda_depth}] = {};",
                        crate::report::c_place(ln.0)
                    ));
                }
                let at_top = self.inst.func.is_none() && self.inlined.is_empty();
                if at_top {
                    self.emit(format!("ol_top_inline = {};", crate::report::c_place(ln.0)));
                }
                self.inlined.push(*located);
                self.emit(format!("for (int64_t i_ = 0; i_ < {n}; i_++) {{"));
                self.depth += 1;
                self.emit(format!("const int64_t d_ = {lambda_depth};"));
                self.emit("(void)d_;");
                self.emit(format!("v{var} = {} + i_;", s.c));
                let bt = self.ty(body);
                let bv = self.ex(body);
                let c = self.conv(&bv, &bt, &et);
                if et == Ty::Bit {
                    self.emit(format!("ol_blist_push({l}, {c});"));
                } else {
                    self.emit(format!("ol_list_push({l}, {});", slot_make(&et, &c)));
                }
                self.depth -= 1;
                self.emit("}");
                self.inlined.pop();
                if at_top {
                    self.emit("ol_top_inline = 0;");
                }
                self.ranges.remove(var);
                self.unhoist(h);
                V::new(l, true)
            }
            K::Return(v) => {
                let rt = self.inst.ret.clone();
                if let Some(v) = v {
                    let vt = self.ty(v);
                    let x = self.ex(v);
                    if vt != Ty::Bot {
                        let c = self.conv(&x, &vt, &rt);
                        self.emit(format!("ol_r = {c};"));
                    }
                }
                for h in self.held.clone().iter().rev() {
                    self.emit(format!("ol_release({h});"));
                }
                self.flush_all();
                self.emit("goto ol_exit;");
                V::plain("0")
            }
            K::Bin(op, a, b) => self.bin(*op, a, b, &ty, ln),
            K::And(a, b) | K::Or(a, b)
                if matches!(self.ty(a), Ty::Dyn(_)) || matches!(self.ty(b), Ty::Dyn(_)) =>
            {
                // A side of several kinds (or, beside one, of another
                // kind): olang's rules. A Bool on the left decides or goes
                // on to the right, which must be a Bool; another kind on
                // the left evaluates the right, then raises naming both.
                let is_and = matches!(e.kind, K::And(..));
                let op = if is_and { "&&" } else { "||" };
                let (at, bt) = (self.ty(a), self.ty(b));
                let x = self.ex(a);
                let x = self.spill(x, &at);
                let r = self.temp(&Ty::Bool, "false");
                let name_of = |t: &Ty, c: &str| match t {
                    Ty::Dyn(_) => format!("ol_dyn_name({c})"),
                    t => format!("\"{}\"", t.type_name()),
                };
                let (a_bool, a_val) = match &at {
                    Ty::Dyn(_) => (
                        format!("ol_dyn_class({}) == 3", x.c),
                        slot_read(&Ty::Bool, &format!("{}->f[0]", x.c)),
                    ),
                    Ty::Bool => ("1".to_string(), x.c.clone()),
                    _ => ("0".to_string(), "false".to_string()),
                };
                self.emit(format!("if ({a_bool}) {{"));
                self.depth += 1;
                if at == Ty::Bool || matches!(at, Ty::Dyn(_)) {
                    self.emit(format!("{r} = {a_val};"));
                    self.emit(format!("if ({}{r}) {{", if is_and { "" } else { "!" }));
                    self.depth += 1;
                    let y = self.ex(b);
                    let y = self.spill(y, &bt);
                    match &bt {
                        Ty::Bool => self.emit(format!("{r} = {};", y.c)),
                        Ty::Dyn(_) => {
                            self.emit(format!(
                                "if (OL_UNLIKELY(ol_dyn_class({y}) != 3)) {{ OL_AT({ln}); ol_fail_binop(\"{op}\", \"Bool\", ol_dyn_name({y})); }}",
                                y = y.c
                            ));
                            self.emit(format!(
                                "{r} = {};",
                                slot_read(&Ty::Bool, &format!("{}->f[0]", y.c))
                            ));
                        }
                        Ty::Bot => {}
                        t => self.emit(format!(
                            "OL_AT({ln}); ol_fail_binop(\"{op}\", \"Bool\", {});",
                            name_of(t, &y.c)
                        )),
                    }
                    self.drop_v(&y);
                    self.depth -= 1;
                    self.emit("}");
                }
                self.depth -= 1;
                if at != Ty::Bool {
                    self.emit("} else {");
                    self.depth += 1;
                    let y = self.ex(b);
                    let y = self.spill(y, &bt);
                    let (an, bn) = (name_of(&at, &x.c), name_of(&bt, &y.c));
                    self.emit(format!("OL_AT({ln}); ol_fail_binop(\"{op}\", {an}, {bn});"));
                    self.drop_v(&y);
                    self.depth -= 1;
                }
                self.emit("}");
                self.drop_v(&x);
                V::plain(r)
            }
            K::And(a, b) | K::Or(a, b) => {
                let is_and = matches!(e.kind, K::And(..));
                let x = self.ex(a);
                let r = self.temp(&Ty::Bool, &x.c);
                self.emit(format!("if ({}{r}) {{", if is_and { "" } else { "!" }));
                self.depth += 1;
                let y = self.ex(b);
                self.emit(format!("{r} = {};", y.c));
                self.depth -= 1;
                self.emit("}");
                V::plain(r)
            }
            K::Neg(a) if matches!(self.ty(a), Ty::Dyn(_)) => {
                let at = self.ty(a);
                let x = self.ex(a);
                let x = self.spill(x, &at);
                let c = self.temp(&Ty::Int, &format!("ol_dyn_class({})", x.c));
                self.emit(format!(
                    "if (OL_UNLIKELY({c} != 1 && {c} != 2)) {{ OL_AT({ln}); ol_fail_unop(\"-\", ol_dyn_name({})); }}",
                    x.c
                ));
                let i = format!(
                    "ol_ineg({}, {ln})",
                    slot_read(&Ty::Int, &format!("{}->f[0]", x.c))
                );
                let f = format!("(-({}))", slot_read(&Ty::Float, &format!("{}->f[0]", x.c)));
                let r = match &ty {
                    Ty::Int => self.temp(&ty, &i),
                    Ty::Float => self.temp(&ty, &f),
                    _ => {
                        let (si, sf) = (slot_make(&Ty::Int, &i), slot_make(&Ty::Float, &f));
                        let r = self.temp(&ty, "NULL");
                        self.emit(format!(
                            "{r} = {c} == 1 ? ol_dyn_new(1, 0, {si}) : ol_dyn_new(2, 0, {sf});"
                        ));
                        r
                    }
                };
                self.drop_v(&x);
                V::new(r, ty.is_heap())
            }
            K::Neg(a) => {
                let at = self.ty(a);
                let x = self.ex(a);
                let x = self.unwrap_one("-", x, &at, ln);
                match at.base() {
                    Ty::Int => V::plain(format!("ol_ineg({}, {ln})", x.c)),
                    _ => V::plain(format!("(-({}))", x.c)),
                }
            }
            K::Not(a) if matches!(self.ty(a), Ty::Dyn(_)) => {
                let b = self.dyn_bool(a, ln, "ol_fail_unop(\"!\", ol_dyn_name(X))");
                V::plain(format!("(!({}))", b.c))
            }
            K::Not(a) => {
                let at = self.ty(a);
                let x = self.ex(a);
                let x = self.unwrap_one("!", x, &at, ln);
                V::plain(format!("(!({}))", x.c))
            }
            K::Call(_, args) => {
                let mut vals = Vec::new();
                for a in args {
                    let at = self.ty(a);
                    let v = self.ex(a);
                    let v = self.spill(v, &at);
                    vals.push(v);
                }
                let Some(&target) = self.inst.calls.get(&e.id) else {
                    // An argument never produced a value: this call is
                    // past a `return` or `break` and never runs.
                    return V::plain("0");
                };
                if self.tail.contains(&e.id) {
                    return self.tail_call(args, vals);
                }
                let depth = self.callee_depth();
                self.note_site(target, ln);
                let mut cargs = vec![depth.to_string()];
                cargs.extend(vals.iter().map(|v| v.c.clone()));
                let out = self.call_inst(target, cargs, ln);
                for v in &vals {
                    self.drop_v(v);
                }
                out
            }
            K::Builtin(b @ (Builtin::MapList | Builtin::Filter | Builtin::Fold), args) => {
                self.higher_order(e, *b, args, &ty, ln)
            }
            K::Builtin(
                b @ (Builtin::Find | Builtin::Any | Builtin::All | Builtin::ColSortBy),
                args,
            ) => self.with_function(e, *b, args, &ty, ln),
            K::Builtin(Builtin::Concat, args) => self.bin(Op::Add, &args[0], &args[1], &ty, ln),
            K::Builtin(b, args) => self.builtin(*b, args, &ty, ln),
            K::Lambda(_, caps) => {
                let Ty::Fun(_, kinds) = &ty else {
                    for c in caps {
                        self.statement(c);
                    }
                    return V::plain("0");
                };
                // No captures: one immortal empty closure serves them all.
                if caps.is_empty() {
                    return V::plain(self.g.empty_rec("ol_lit_noclo", 0));
                }
                let kinds = kinds.clone();
                let parts: Vec<(&Expr, Ty)> = caps
                    .iter()
                    .zip(&kinds)
                    .map(|(c, t)| (c, t.clone()))
                    .collect();
                self.make_rec(&parts, kinds.len(), 0, |i| i)
            }
            K::CallValue(callee, args) => {
                let ft = self.ty(callee);
                let fv = self.ex(callee);
                let fv = self.spill(fv, &ft);
                let mut vals = Vec::new();
                for a in args {
                    let at = self.ty(a);
                    let v = self.ex(a);
                    vals.push(self.spill(v, &at));
                }
                let (Ty::Fun(_, caps), Some(&target)) = (&ft, self.inst.calls.get(&e.id)) else {
                    for v in &vals {
                        self.drop_v(v);
                    }
                    self.drop_v(&fv);
                    return V::plain("0");
                };
                self.note_site(target, ln);
                let mut cargs = self.closure_args(&fv.c, caps);
                cargs.extend(vals.iter().map(|v| v.c.clone()));
                let out = self.call_inst(target, cargs, ln);
                for v in &vals {
                    self.drop_v(v);
                }
                self.drop_v(&fv);
                out
            }
            K::Index(o, i) if matches!(self.ty(o), Ty::Tuple(_)) => {
                let Ty::Tuple(ts) = self.ty(o) else {
                    unreachable!()
                };
                let ov = self.ex(o);
                let ov = self.spill(ov, &Ty::Tuple(ts.clone()));
                let iv = self.ex(i);
                let slot = match &i.kind {
                    K::Int(n) if usize::try_from(*n).is_ok_and(|n| n < ts.len()) => {
                        format!("{}->f[{n}]", ov.c)
                    }
                    K::Int(n) => {
                        self.emit(format!(
                            "OL_AT({ln}); ol_fail_tuple_index(INT64_C({n}), {});",
                            ts.len()
                        ));
                        self.drop_v(&ov);
                        return V::plain("0");
                    }
                    _ => {
                        let iv = self.spill(iv, &Ty::Int);
                        format!("ol_tuple_get({}, {}, {ln})", ov.c, iv.c)
                    }
                };
                if ty == Ty::Bot {
                    self.drop_v(&ov);
                    return V::plain("0");
                }
                let x = slot_read(&ty, &slot);
                self.borrowed_part(ov, x, &ty)
            }
            K::Index(o, i) if self.ty(o) == Ty::Str => {
                let sv = self.ex(o);
                let sv = self.spill(sv, &Ty::Str);
                let iv = self.ex(i);
                if self.ty(i) == Ty::Bot {
                    self.drop_v(&sv);
                    return V::plain("0");
                }
                let r = self.temp(&Ty::Str, &format!("ol_str_index({}, {}, {ln})", sv.c, iv.c));
                self.drop_v(&sv);
                V::new(r, true)
            }
            K::Index(o, i) if !matches!(self.ty(o).base(), Ty::List(_)) => {
                let ot = self.ty(o);
                let ov = self.ex(o);
                let ov = self.spill(ov, &ot);
                let it = self.ty(i);
                let iv = self.ex(i);
                let iv = self.spill(iv, &it);
                if matches!(ot, Ty::Bot) || it == Ty::Bot {
                    return V::plain("0");
                }
                let name = match &i.kind {
                    K::Str(s) if matches!(ot.base(), Ty::Rec(_) | Ty::Sum(_)) => {
                        Some(s.to_string())
                    }
                    _ => None,
                };
                let r = match &name {
                    Some(n) => self.read_entry(&ov, &ot, Some(n), None, &ty),
                    None => self.read_entry(&ov, &ot, None, Some((&iv, &it)), &ty),
                };
                self.drop_v(&iv);
                self.drop_v(&ov);
                r
            }
            K::Field(o, name) => {
                if let K::Read(Place::Local(v)) = o.kind
                    && self.own_first == Some(v)
                    && let Ty::Rec(fs) = &self.inst.args[0]
                    && let Some(k) = field_index(fs, name)
                {
                    return V::plain(format!("s{v}_{k}"));
                }
                let ot = self.ty(o);
                let ov = self.ex(o);
                let ov = self.spill(ov, &ot);
                if ot == Ty::Bot {
                    return V::plain("0");
                }
                if let Ty::Struct(sname, fs) = &ot
                    && field_index(fs, name).is_none()
                {
                    let msg = c_string(&format!("{sname} has no field or method '{name}'"));
                    self.emit(format!("OL_AT({ln}); ol_fail_type({msg});"));
                    self.drop_v(&ov);
                    return V::plain("0");
                }
                let r = self.read_entry(&ov, &ot, Some(name), None, &ty);
                self.drop_v(&ov);
                r
            }
            K::Map(entries) => {
                let et = elem(&ty);
                let l = self.temp(
                    &ty,
                    &format!("ol_map_new({}, {})", entries.len(), et.is_heap() as i32),
                );
                self.put_entries(&l, entries, &et);
                V::new(l, true)
            }
            K::Rec(fields) => {
                let Ty::Rec(fs) = &ty else {
                    return V::plain("0");
                };
                let fs = fs.clone();
                let mut vals = Vec::with_capacity(fields.len());
                for ((_, v), (_, ft)) in fields.iter().zip(&fs) {
                    let vt = self.ty(v);
                    let x = self.ex(v);
                    if vt == Ty::Bot {
                        return V::plain("0");
                    }
                    let c = self.conv(&x, &vt, ft);
                    vals.push(self.spill(V::plain(c), ft).c);
                }
                let id = self.g.shape_id(&fs);
                let r = self.temp(
                    &ty,
                    &format!(
                        "ol_rec_new({}, UINT64_C({}), {id})",
                        fs.len(),
                        heap_mask(&fs)
                    ),
                );
                for (i, ((_, ft), c)) in fs.iter().zip(&vals).enumerate() {
                    self.emit(format!("{r}->f[{i}] = {};", slot_make(ft, c)));
                }
                V::new(r, true)
            }
            K::Spread { map, parts } => {
                if ty == Ty::Bot {
                    for x in parts {
                        self.statement(x);
                    }
                    return V::plain("0");
                }
                if *map {
                    self.spread_map(parts, &ty)
                } else {
                    self.spread_rec(parts, &ty)
                }
            }
            K::Coalesce(a, b) if matches!(&a.kind, K::Index(o, _) if matches!(self.ty(o).base(), Ty::List(_))) =>
            {
                let K::Index(o, i) = &a.kind else {
                    unreachable!("matched above")
                };
                self.item_or(o, i, &self.ty(a), b, &ty, ln)
            }
            K::Coalesce(a, b) => {
                let at = self.ty(a);
                match &at {
                    Ty::Opt(inner) => {
                        let av = self.ex(a);
                        let av = self.spill(av, &at);
                        let r = self.temp(&ty, zero(&ty));
                        let (h, val) = opt_parts(inner, &av.c);
                        self.emit(format!("if ({h}) {{"));
                        self.depth += 1;
                        let c = self.conv(
                            &V {
                                c: val,
                                owned: av.owned,
                                chk: None,
                                deps: Vec::new(),
                            },
                            inner,
                            &ty,
                        );
                        self.emit(format!("{r} = {c};"));
                        self.depth -= 1;
                        self.emit("} else {");
                        self.depth += 1;
                        let bt = self.ty(b);
                        let bv = self.ex(b);
                        if bt != Ty::Bot {
                            let c = self.conv(&bv, &bt, &ty);
                            self.emit(format!("{r} = {c};"));
                        }
                        self.depth -= 1;
                        self.emit("}");
                        V::new(r, ty.is_heap())
                    }
                    Ty::Unit => {
                        self.statement(a);
                        self.ex(b)
                    }
                    Ty::Dyn(ms) if ms.contains(&Ty::Unit) => {
                        let rest: Vec<Ty> =
                            ms.iter().filter(|m| **m != Ty::Unit).cloned().collect();
                        let av = self.ex(a);
                        let av = self.spill(av, &at);
                        let r = self.temp(&ty, zero(&ty));
                        self.emit(format!("if ({}) {{", av.c));
                        self.depth += 1;
                        let c = if let [m] = rest.as_slice() {
                            // One kind besides `()`: its value, out of the box.
                            let val = V::plain(slot_read(m, &format!("{}->f[0]", av.c)));
                            self.conv(&val, m, &ty)
                        } else {
                            let val = V::plain(av.c.clone());
                            self.conv(&val, &at, &ty)
                        };
                        self.emit(format!("{r} = {c};"));
                        self.depth -= 1;
                        self.emit("} else {");
                        self.depth += 1;
                        let bt = self.ty(b);
                        let bv = self.ex(b);
                        if bt != Ty::Bot {
                            let c = self.conv(&bv, &bt, &ty);
                            self.emit(format!("{r} = {c};"));
                        }
                        self.depth -= 1;
                        self.emit("}");
                        self.drop_v(&av);
                        V::new(r, ty.is_heap())
                    }
                    // Never `()`: the default is not evaluated.
                    _ => self.ex(a),
                }
            }
            K::ForMap {
                key,
                val,
                map,
                body,
            } => {
                let mt = self.ty(map);
                let mv = self.ex(map);
                if mt == Ty::Bot {
                    return V::plain("0");
                }
                let owned = self.own_str(&mv, &mt);
                let l = self.temp(&mt, &owned);
                let et = elem(&mt);
                self.held.push(l.clone());
                let h = self.hoist(&[body]);
                self.tmp += 1;
                let k = format!("k{}", self.tmp);
                self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                self.depth += 1;
                if let Some(kv) = key {
                    self.emit(format!(
                        "{{ ol_str *old = v{kv}; v{kv} = (ol_str *)ol_retain({l}->keys[{k}]); ol_release(old); }}"
                    ));
                }
                if let Some(vv) = val {
                    let x = slot_read(&et, &format!("{l}->vals[{k}]"));
                    if et.is_heap() {
                        self.emit(format!(
                            "{{ {t} old = v{vv}; v{vv} = ({t})ol_retain({x}); ol_release(old); }}",
                            t = cty(&et)
                        ));
                    } else {
                        self.emit(format!("v{vv} = {x};"));
                    }
                }
                self.statement(body);
                self.depth -= 1;
                self.emit("}");
                self.held.pop();
                self.unhoist(h);
                self.emit(format!("ol_release({l});"));
                V::plain("0")
            }
            K::Index(o, i) => {
                if let Some(slot) = self.proven_read(o, i) {
                    if is_bytes(&self.ty(o)) {
                        return V::plain(format!("((int64_t){slot})"));
                    }
                    return V::plain(slot_read(&ty, &slot));
                }
                if let K::Read(p) = o.kind
                    && let Some((d, n)) = self.hoisted_of(p)
                {
                    let iv = self.ex(i);
                    let iv = self.guarded_index(iv, &n);
                    if is_bytes(&self.ty(o)) {
                        return V::plain(format!("ol_byte_get({d}, {n}, {}, {ln})", iv.c));
                    }
                    if ty == Ty::Bot {
                        // A list that is always empty: its items have no
                        // kind and no code uses the value, so the check,
                        // which fails, is a statement of its own.
                        self.emit(format!("(void)ol_slot_get({d}, {n}, {}, {ln});", iv.c));
                        return V::plain("0");
                    }
                    return V::plain(slot_read(
                        &ty,
                        &format!("ol_slot_get({d}, {n}, {}, {ln})", iv.c),
                    ));
                }
                let ot = self.ty(o);
                let ov = self.ex(o);
                let ov = self.spill(ov, &ot);
                let iv = self.ex(i);
                if matches!(ty, Ty::Bot) && ot == Ty::Bot {
                    return V::plain("0");
                }
                // A list that may be `()`: olang's type error when it is.
                let iv = if matches!(ot, Ty::Opt(_)) {
                    let iv = self.spill(iv, &Ty::Int);
                    self.emit(format!(
                        "if (OL_UNLIKELY(!{})) {{ OL_AT({ln}); ol_fail_type(\"Only lists, tuples, and strings can be indexed\"); }}",
                        ov.c
                    ));
                    iv
                } else {
                    iv
                };
                let iv = self.guarded_index(iv, &format!("{}->len", ov.c));
                if ty == Ty::Bot && matches!(ot.base(), Ty::List(_)) {
                    // As above: an index into an always-empty list.
                    self.emit(format!("(void)ol_list_get({}, {}, {ln});", ov.c, iv.c));
                    self.drop_v(&ov);
                    return V::plain("0");
                }
                let x = if is_bytes(&ot) {
                    format!("ol_blist_get({}, {}, {ln})", ov.c, iv.c)
                } else {
                    slot_read(&ty, &format!("ol_list_get({}, {}, {ln})", ov.c, iv.c))
                };
                if ov.owned {
                    let c = if ty.is_heap() {
                        format!("({})ol_retain({x})", cty(&ty))
                    } else {
                        x
                    };
                    let t = self.temp(&ty, &c);
                    self.drop_v(&ov);
                    V::new(t, ty.is_heap())
                } else if ty.is_heap() {
                    // Borrowed from the list, which a variable holds.
                    let t = self.temp(&ty, &x);
                    V::plain(t)
                } else {
                    V::plain(x)
                }
            }
            K::List(items) if is_bytes(&ty) => {
                let l = self.temp(&ty, &format!("ol_blist_new({})", items.len()));
                for it in items {
                    let v = self.ex(it);
                    self.emit(format!("ol_blist_push({l}, {});", v.c));
                }
                V::new(l, true)
            }
            K::List(items) => {
                let et = elem(&ty);
                let l = self.temp(
                    &ty,
                    &format!("ol_list_new({}, {})", items.len(), et.is_heap() as i32),
                );
                for it in items {
                    let it_ty = self.ty(it);
                    let v = self.ex(it);
                    let c = self.conv(&v, &it_ty, &et);
                    self.emit(format!("ol_list_push({l}, {});", slot_make(&et, &c)));
                }
                V::new(l, true)
            }
            K::Tuple(items) => {
                let Ty::Tuple(ts) = &ty else {
                    return V::plain("0");
                };
                let ts = ts.clone();
                let mut parts = Vec::with_capacity(items.len());
                for (it, t) in items.iter().zip(&ts) {
                    parts.push((it, t.clone()));
                }
                self.make_rec(&parts, ts.len(), SHAPE_TUPLE, |i| i)
            }
            K::Ok(v) | K::Err(v) => {
                let Ty::Res(ok, err) = &ty else {
                    return V::plain("0");
                };
                let (t, shape) = match e.kind {
                    K::Ok(_) => ((**ok).clone(), SHAPE_OK),
                    _ => ((**err).clone(), SHAPE_ERR),
                };
                self.make_rec(&[(&**v, t)], 1, shape, |i| i)
            }
            K::Struct(_, vals) => {
                let Ty::Struct(_, fs) = &ty else {
                    return V::plain("0");
                };
                let fs = fs.clone();
                let parts: Vec<(&Expr, Ty)> = vals
                    .iter()
                    .map(|(slot, v)| (v, fs[*slot].1.clone()))
                    .collect();
                let slots: Vec<usize> = vals.iter().map(|(slot, _)| *slot).collect();
                // the struct's own slot kinds, for the heap mask
                self.make_rec_kinds(
                    &parts,
                    &fs.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>(),
                    0,
                    |i| slots[i],
                )
            }
            K::Variant(en, v, args) => {
                let Ty::Enum(_, vs) = &ty else {
                    return V::plain("0");
                };
                if args.is_empty() {
                    let name = self.g.unit_variant(*en, *v);
                    return V::plain(name);
                }
                let ts = vs[*v].1.clone();
                let parts: Vec<(&Expr, Ty)> =
                    args.iter().zip(&ts).map(|(a, t)| (a, t.clone())).collect();
                self.make_rec(&parts, ts.len(), *v as i32, |i| i)
            }
            K::Try(v) => self.try_op(v, &ty),
            K::Match {
                var,
                value,
                arms,
                valued,
            } => self.match_expr(*var, value, arms, *valued, &ty, ln),
            K::Template(parts) => {
                self.tmp += 1;
                let b = format!("b{}", self.tmp);
                self.emit(format!("ol_buf {b} = {{0}};"));
                for p in parts {
                    match p {
                        TPart::Lit(s) => {
                            self.emit(format!("ol_buf_put(&{b}, {}, {});", c_string(s), s.len()));
                        }
                        TPart::Val(v) => {
                            let vt = self.ty(v);
                            let x = self.ex(v);
                            let x = self.spill(x, &vt);
                            self.put(&b, &x, &vt);
                            self.drop_v(&x);
                        }
                    }
                }
                let t = self.temp(&Ty::Str, &format!("ol_buf_finish(&{b})"));
                V::new(t, true)
            }
        }
    }

    /// A map key as the runtime takes it: the suffix of the function to
    /// call (`_s` for a String, `_i` for an Int) and the C value. A Bool
    /// key is its text.
    fn key_c(&mut self, k: &V, kt: &Ty) -> (&'static str, String) {
        match kt {
            Ty::Int => ("i", k.c.clone()),
            Ty::Bool => {
                let t = self.g.lit("true");
                let f = self.g.lit("false");
                ("s", format!("({} ? {t} : {f})", k.c))
            }
            _ => ("s", k.c.clone()),
        }
    }

    /// Set `k` to the owned value `vc` (of kind `et`) in the map `m`, which
    /// this code owns alone. Takes over `k`'s count.
    fn map_put(&mut self, m: &str, k: &V, kt: &Ty, vc: &str, et: &Ty) {
        let heap = et.is_heap() as i32;
        let slot = slot_make(et, vc);
        match kt {
            Ty::Int => self.emit(format!("ol_map_put_i({m}, {}, {slot}, {heap});", k.c)),
            Ty::Bool => {
                let (_, kc) = self.key_c(k, kt);
                self.emit(format!("ol_map_put_s({m}, {kc}, {slot}, {heap});"));
            }
            _ => {
                let kc = self.own_str(k, &Ty::Str);
                self.emit(format!("ol_map_put_s({m}, {kc}, {slot}, {heap});"));
            }
        }
    }

    /// A map literal's entries evaluated in order and set in `m`.
    fn put_entries(&mut self, m: &str, entries: &[(Expr, Expr)], et: &Ty) {
        for (k, v) in entries {
            let kt = self.ty(k);
            let kv = self.ex(k);
            let kv = self.spill(kv, &kt);
            let vt = self.ty(v);
            let vv = self.ex(v);
            if kt == Ty::Bot || vt == Ty::Bot {
                continue;
            }
            let vc = self.conv(&vv, &vt, et);
            let vc = self.spill(V::plain(vc), et);
            self.map_put(m, &kv, &kt, &vc.c, et);
        }
    }

    /// `o.name`, `o[k]` or `map_get(o, k)`: a record's field (or `()` for
    /// one it lacks), or a map's value or `()`. `ov` is `o`'s value, a
    /// name or a literal; the caller drops it.
    fn read_entry(
        &mut self,
        ov: &V,
        ot: &Ty,
        name: Option<&str>,
        key: Option<(&V, &Ty)>,
        ty: &Ty,
    ) -> V {
        let (guard, inner) = match ot {
            Ty::Opt(i) => (Some(ov.c.clone()), (**i).clone()),
            t => (None, t.clone()),
        };
        if matches!(ty, Ty::Unit | Ty::Bot) || matches!(inner, Ty::Unit | Ty::Bot) {
            return V::plain("0");
        }
        let (present, slot) = match &inner {
            Ty::Rec(fs) | Ty::Struct(_, fs) => {
                let i = field_index(fs, name.expect("a record field by name"))
                    .expect("a field the record has");
                let present = match &guard {
                    Some(g) => format!("({g} != NULL)"),
                    None => "1".to_string(),
                };
                (present, format!("{}->f[{i}]", ov.c))
            }
            Ty::Sum(ss) => {
                let name = name.expect("a record field by name");
                let at = self.g.sum_slot(ss, name, &ov.c);
                let e = self.temp(&Ty::Int, &at);
                (
                    format!("({e} >= 0)"),
                    format!("{}->f[{e} < 0 ? 0 : {e}]", ov.c),
                )
            }
            Ty::Map(_) => {
                let (suffix, kc) = match key {
                    Some((k, kt)) => self.key_c(k, kt),
                    None => ("s", self.g.lit(name.expect("a key"))),
                };
                let find = format!("ol_map_find_{suffix}({}, {kc})", ov.c);
                let find = match &guard {
                    Some(g) => format!("({g} ? {find} : -1)"),
                    None => find,
                };
                let e = self.temp(&Ty::Int, &find);
                (format!("({e} >= 0)"), format!("{}->vals[{e}]", ov.c))
            }
            other => unreachable!("reading an entry of {other}"),
        };
        let c = match ty {
            Ty::Opt(v) if v.is_heap() => format!("({present} ? {} : NULL)", slot_read(v, &slot)),
            Ty::Opt(_) => format!("({present} ? (ol_opt){{1, {slot}}} : (ol_opt){{0}})"),
            // a value of several kinds, () among them: NULL when absent
            Ty::Dyn(_) => format!("({present} ? {} : NULL)", slot_read(ty, &slot)),
            t => slot_read(t, &slot),
        };
        if ov.owned {
            let c = if ty.is_heap() {
                format!("({})ol_retain({c})", cty(ty))
            } else {
                c
            };
            let t = self.temp(ty, &c);
            V::new(t, ty.is_heap())
        } else if ty.is_heap() || matches!(ty, Ty::Opt(_)) {
            // Borrowed from the map or record, which a variable holds.
            let t = self.temp(ty, &c);
            V::plain(t)
        } else {
            V::plain(c)
        }
    }

    /// `#{ ...a, "k": v, ...b }`: the first map part copied (in place when
    /// it is a temporary), the rest set over it in order.
    fn spread_map(&mut self, parts: &[Expr], ty: &Ty) -> V {
        let et = elem(ty);
        let heap = et.is_heap() as i32;
        let mut acc: Option<String> = None;
        for part in parts {
            match &part.kind {
                K::Map(entries) => {
                    let l = match &acc {
                        Some(l) => l.clone(),
                        None => {
                            let l =
                                self.temp(ty, &format!("ol_map_new({}, {heap})", entries.len()));
                            acc = Some(l.clone());
                            l
                        }
                    };
                    self.put_entries(&l, entries, &et);
                }
                _ => {
                    let pt = self.ty(part);
                    let pv = self.ex(part);
                    match &acc {
                        None => {
                            let c = self.own_str(&pv, &pt);
                            acc = Some(self.temp(ty, &format!("ol_map_own({c})")));
                        }
                        Some(l) => {
                            let pv = self.spill(pv, &pt);
                            self.emit(format!("ol_map_merge({l}, {});", pv.c));
                            self.drop_v(&pv);
                        }
                    }
                }
            }
        }
        let l = match acc {
            Some(l) => l,
            None => self.temp(ty, &format!("ol_map_new(0, {heap})")),
        };
        V::new(l, true)
    }

    /// `{ ...r, k: v }`: every part evaluated in order, then a record of
    /// the result's shape built, each field from the last part that has
    /// it.
    fn spread_rec(&mut self, parts: &[Expr], ty: &Ty) -> V {
        let Ty::Rec(fs) = ty else {
            return V::plain("0");
        };
        // In an owning variant, `{ ...p, k: v }` of its own record (same
        // fields): written in place when nothing else holds it.
        if let Some(K::Read(Place::Local(v))) = parts.first().map(|x| &x.kind)
            && self.own_first == Some(*v)
        {
            let fs = fs.clone();
            let Some(vals) = self.rec_literal_values(&parts[1..]) else {
                return V::plain("0");
            };
            let r = self.temp(ty, &format!("ol_rec_own(v{v})"));
            self.emit(format!("v{v} = NULL;"));
            self.rec_write_fields(&r, &fs, vals);
            return V::new(r, true);
        }
        // Per part: a literal's (name, owned value, kind)s, or a record
        // value and its kind.
        enum Part {
            Lit(Vec<(String, V, Ty)>),
            Val(V, Ty),
        }
        let mut done = Vec::with_capacity(parts.len());
        for part in parts {
            match &part.kind {
                K::Rec(fields) => {
                    let mut out = Vec::new();
                    for (n, v) in fields {
                        let vt = self.ty(v);
                        let x = self.ex(v);
                        let c = self.own_str(&x, &vt);
                        let t = self.spill(V::plain(c), &vt);
                        out.push((n.clone(), V::new(t.c, vt.is_heap()), vt));
                    }
                    done.push(Part::Lit(out));
                }
                _ => {
                    let pt = self.ty(part);
                    let pv = self.ex(part);
                    let pv = self.spill(pv, &pt);
                    done.push(Part::Val(pv, pt));
                }
            }
        }
        let id = self.g.shape_id(fs);
        let r = self.temp(
            ty,
            &format!(
                "ol_rec_new({}, UINT64_C({}), {id})",
                fs.len(),
                heap_mask(fs)
            ),
        );
        let mut used: Vec<(usize, usize)> = Vec::new();
        for (i, (n, ft)) in fs.iter().enumerate() {
            for (pi, part) in done.iter().enumerate().rev() {
                match part {
                    Part::Lit(fields) => {
                        if let Some(j) = fields.iter().position(|(m, _, _)| m == n) {
                            let (_, v, vt) = &fields[j];
                            let c = self.conv(v, vt, ft);
                            self.emit(format!("{r}->f[{i}] = {};", slot_make(ft, &c)));
                            used.push((pi, j));
                            break;
                        }
                    }
                    Part::Val(v, Ty::Rec(g)) => {
                        if let Some(j) = field_index(g, n) {
                            let x = slot_read(&g[j].1, &format!("{}->f[{j}]", v.c));
                            let x = if ft.is_heap() {
                                format!("({})ol_retain({x})", cty(ft))
                            } else {
                                x
                            };
                            self.emit(format!("{r}->f[{i}] = {};", slot_make(ft, &x)));
                            break;
                        }
                    }
                    Part::Val(..) => {}
                }
            }
        }
        for (pi, part) in done.iter().enumerate() {
            match part {
                Part::Lit(fields) => {
                    for (j, (_, v, _)) in fields.iter().enumerate() {
                        if !used.contains(&(pi, j)) {
                            self.drop_v(v);
                        }
                    }
                }
                Part::Val(v, _) => self.drop_v(v),
            }
        }
        V::new(r, true)
    }

    /// `x = map_set(x, k, v)`, `x = map_remove(x, k)`, `x = #{ ...x, k: v }`
    /// and `x = { ...x, f: v }` (same fields): `x` changed in place when it
    /// is the only owner of its map or record, copied once otherwise.
    fn store_in_place(&mut self, p: Place, v: &Expr) -> bool {
        let (name, pty) = self.place(p);
        let reads_p = |e: &Expr| matches!(e.kind, K::Read(q) if q == p);
        match (&pty, &v.kind) {
            (Ty::Map(et), K::Builtin(Builtin::MapSet, args))
                if args.len() == 3 && reads_p(&args[0]) =>
            {
                let et = (**et).clone();
                let kt = self.ty(&args[1]);
                let kv = self.ex(&args[1]);
                let kv = self.spill(kv, &kt);
                let vt = self.ty(&args[2]);
                let vv = self.ex(&args[2]);
                if kt == Ty::Bot || vt == Ty::Bot {
                    return true;
                }
                let vc = self.conv(&vv, &vt, &et);
                let vc = self.spill(V::plain(vc), &et);
                self.emit(format!("{name} = ol_map_own({name});"));
                self.map_put(&name, &kv, &kt, &vc.c, &et);
                true
            }
            (Ty::Map(_), K::Builtin(Builtin::MapRemove, args))
                if args.len() == 2 && reads_p(&args[0]) =>
            {
                let kt = self.ty(&args[1]);
                let kv = self.ex(&args[1]);
                let kv = self.spill(kv, &kt);
                if kt == Ty::Bot {
                    return true;
                }
                let (suffix, kc) = self.key_c(&kv, &kt);
                self.emit(format!("{name} = ol_map_without_{suffix}({name}, {kc});"));
                self.drop_v(&kv);
                true
            }
            (Ty::Map(et), K::Spread { map: true, parts })
                if parts.first().is_some_and(reads_p)
                    && parts[1..].iter().all(|x| matches!(x.kind, K::Map(_))) =>
            {
                let et = (**et).clone();
                let mut puts = Vec::new();
                for part in &parts[1..] {
                    let K::Map(entries) = &part.kind else {
                        unreachable!()
                    };
                    for (k, v) in entries {
                        let kt = self.ty(k);
                        let kv = self.ex(k);
                        let kv = self.spill(kv, &kt);
                        let vt = self.ty(v);
                        let vv = self.ex(v);
                        if kt == Ty::Bot || vt == Ty::Bot {
                            return true;
                        }
                        let vc = self.conv(&vv, &vt, &et);
                        let vc = self.spill(V::plain(vc), &et);
                        puts.push((kv, kt, vc));
                    }
                }
                self.emit(format!("{name} = ol_map_own({name});"));
                for (kv, kt, vc) in puts {
                    self.map_put(&name, &kv, &kt, &vc.c, &et);
                }
                true
            }
            (Ty::Rec(fs), K::Spread { map: false, parts })
                if parts.first().is_some_and(reads_p)
                    && parts[1..].iter().all(|x| matches!(x.kind, K::Rec(_)))
                    && self.ty(v) == pty =>
            {
                let fs = fs.clone();
                let Some(vals) = self.rec_literal_values(&parts[1..]) else {
                    return true;
                };
                self.emit(format!("{name} = ol_rec_own({name});"));
                self.rec_write_fields(&name, &fs, vals);
                true
            }
            _ => false,
        }
    }

    /// The values of record literal parts (`{ ...r, k: v }` after `r`),
    /// evaluated in order and owned; None when one never produces a value.
    fn rec_literal_values(&mut self, parts: &[Expr]) -> Option<Vec<(String, V, Ty)>> {
        let mut vals: Vec<(String, V, Ty)> = Vec::new();
        for part in parts {
            let K::Rec(fields) = &part.kind else {
                unreachable!()
            };
            for (n, x) in fields {
                let vt = self.ty(x);
                let xv = self.ex(x);
                if vt == Ty::Bot {
                    return None;
                }
                let c = self.own_str(&xv, &vt);
                let t = self.spill(V::plain(c), &vt);
                vals.push((n.clone(), V::new(t.c, vt.is_heap()), vt));
            }
        }
        Some(vals)
    }

    /// Write `rec_literal_values` into the record `name` owns alone.
    fn rec_write_fields(&mut self, name: &str, fs: &[(String, Ty)], vals: Vec<(String, V, Ty)>) {
        for (j, (n, v, vt)) in vals.iter().enumerate() {
            // A later literal entry of the same name wins.
            if vals[j + 1..].iter().any(|(m, _, _)| m == n) {
                self.drop_v(v);
                continue;
            }
            let i = field_index(fs, n).expect("the record has the field");
            let ft = &fs[i].1;
            let c = self.conv(v, vt, ft);
            if ft.is_heap() {
                self.emit(format!(
                    "{{ void *old = {name}->f[{i}].p; {name}->f[{i}] = {}; ol_release(old); }}",
                    slot_make(ft, &c)
                ));
            } else {
                self.emit(format!("{name}->f[{i}] = {};", slot_make(ft, &c)));
            }
        }
    }

    /// `xs[i] = f(xs[i], ..)`, `f` a function whose owning variant updates
    /// its record in place: the element is taken out of the list (which
    /// this code then owns alone) and handed to `f`, so a record nothing
    /// else holds is rewritten instead of copied. The arguments are
    /// evaluated, and fail, as for a plain call; the element leaves the
    /// list only after them, so they still see it.
    fn hand_over(
        &mut self,
        place: Place,
        index: &Expr,
        value: &Expr,
        subscript: bool,
        ln: Where,
    ) -> bool {
        let Place::Local(_) = place else { return false };
        let K::Call(_, args) = &value.kind else {
            return false;
        };
        let Some(&target) = self.inst.calls.get(&value.id) else {
            return false;
        };
        if !self.g.hand_over || self.tail.contains(&value.id) || self.hoisted_of(place).is_some() {
            return false;
        }
        let K::Read(Place::Local(iv)) = index.kind else {
            return false;
        };
        let Some(K::Index(o, ix)) = args.first().map(|a| &a.kind) else {
            return false;
        };
        if !matches!(o.kind, K::Read(q) if q == place)
            || !matches!(ix.kind, K::Read(Place::Local(j)) if j == iv)
        {
            return false;
        }
        if args[1..].iter().any(assigns) {
            return false;
        }
        let (name, pty) = self.place(place);
        let et = elem(&pty);
        let callee = &self.g.t.insts[target];
        if !matches!(et, Ty::Rec(_))
            || callee.args[0] != et
            || callee.ret != et
            || self.ty(&args[0]) != et
        {
            return false;
        }
        if self.g.reusable(target).is_none() {
            return false;
        }
        let i = self.ex(index);
        let i = self.spill(i, &Ty::Int);
        let mut vals = Vec::new();
        for a in args {
            let at = self.ty(a);
            let v = self.ex(a);
            vals.push(self.spill(v, &at));
        }
        self.flush_all();
        self.note_site(target, ln);
        if self.inst.func.is_some() {
            self.emit(format!(
                "if (OL_UNLIKELY(d_ >= OL_MAX_DEPTH - 1)) {{ OL_AT({ln}); ol_fail_depth(); }}"
            ));
        }
        self.g.own_wanted.insert(target);
        self.emit(format!("{name} = ol_list_own({name});"));
        self.emit(format!("{name}->heap = 1;"));
        let taken = self.temp(&et, &format!("({}){name}->data[{}].p", cty(&et), i.c));
        self.emit(format!("{name}->data[{}].p = NULL;", i.c));
        let depth = self.callee_depth();
        let mut cargs = vec![depth.to_string(), taken];
        cargs.extend(vals[1..].iter().map(|v| v.c.clone()));
        let r = self.temp(
            &et,
            &format!("{}({})", self.g.fname_owning(target), cargs.join(", ")),
        );
        for v in &vals {
            self.drop_v(v);
        }
        self.emit(format!(
            "ol_list_put({name}, {}, {}, {subscript}, {ln});",
            i.c,
            slot_make(&et, &r)
        ));
        true
    }

    fn put(&mut self, b: &str, x: &V, t: &Ty) {
        let code = self.g.put_code(&format!("&{b}"), &x.c, t, true);
        self.emit(code);
    }

    fn branch(&mut self, e: &Expr, r: Option<&str>, ty: &Ty) {
        self.depth += 1;
        let saved = self.line;
        let et = self.ty(e);
        match r {
            Some(r) if et != Ty::Bot => {
                let v = self.ex(e);
                let c = self.conv(&v, &et, ty);
                self.emit(format!("{r} = {c};"));
            }
            _ => self.statement(e),
        }
        self.line = saved;
        self.depth -= 1;
    }

    /// Give a value a name of its own when it is not one already, so it is
    /// computed once and at this point.
    fn spill(&mut self, v: V, ty: &Ty) -> V {
        if is_trivial(&v.c) || matches!(ty, Ty::Unit | Ty::Bot) {
            return v;
        }
        let t = self.temp(ty, &v.c);
        V {
            c: t,
            owned: v.owned,
            chk: v.chk,
            deps: v.deps,
        }
    }

    fn store(&mut self, p: Place, v: &Expr) {
        let (name, pty) = self.place(p);
        let vt = self.ty(v);
        if let Place::Local(var) = p
            && matches!(pty, Ty::Float | Ty::Int | Ty::Bool)
            && vt == pty
        {
            self.store_scalar(var, &name, v);
            return;
        }
        // `xs = xs + [a, b]` / `xs = xs + ys`: extended in place when `xs`
        // owns its list alone.
        if let (Ty::List(_), K::Bin(Op::Add, a, b)) = (&pty, &v.kind)
            && matches!(a.kind, K::Read(q) if q == p)
        {
            let et = elem(&pty);
            let heap = et.is_heap() as i32;
            if et == Ty::Bit {
                if let K::List(items) = &b.kind {
                    let mut vals = Vec::new();
                    for it in items {
                        let x = self.ex(it);
                        vals.push(self.spill(x, &Ty::Int));
                    }
                    self.emit(format!("{name} = ol_blist_own({name});"));
                    for x in vals {
                        self.emit(format!("ol_blist_push({name}, {});", x.c));
                    }
                    return;
                }
                let bt = self.ty(b);
                let y = self.ex(b);
                let y = self.spill(y, &bt);
                self.emit(format!("{name} = ol_blist_extend({name}, {});", y.c));
                self.drop_v(&y);
                return;
            }
            if let K::List(items) = &b.kind {
                let mut vals = Vec::new();
                for it in items {
                    let it_ty = self.ty(it);
                    let x = self.ex(it);
                    let c = self.own_str(&x, &it_ty);
                    vals.push(self.spill(V::plain(c), &it_ty));
                }
                self.emit(format!("{name} = ol_list_own({name});"));
                if heap == 1 {
                    self.emit(format!("{name}->heap = 1;"));
                }
                for x in vals {
                    self.emit(format!("ol_list_push({name}, {});", slot_make(&et, &x.c)));
                }
                return;
            }
            let bt = self.ty(b);
            let y = self.ex(b);
            let y = self.spill(y, &bt);
            self.emit(format!("{name} = ol_list_extend({name}, {}, {heap});", y.c));
            self.drop_v(&y);
            return;
        }
        // `s = s + t`: appended in place when `s` owns its string alone,
        // so a string built up in a loop costs linear time. (Code `t` runs
        // cannot assign `s`: functions capture by value.)
        if let (Ty::Str, K::Bin(Op::Add, a, b)) = (&pty, &v.kind)
            && matches!(a.kind, K::Read(q) if q == p)
            && self.ty(b) == Ty::Str
        {
            let y = self.ex(b);
            let y = self.spill(y, &Ty::Str);
            self.emit(format!("{name} = ol_str_append({name}, {});", y.c));
            self.drop_v(&y);
            return;
        }
        if self.store_in_place(p, v) {
            return;
        }
        let x = self.ex(v);
        if vt == Ty::Bot {
            return;
        }
        if pty.is_heap() {
            let c = self.conv(&x, &vt, &pty);
            self.emit(format!(
                "{{ {t} old = {name}; {name} = {c}; ol_release(old); }}",
                t = cty(&pty)
            ));
        } else if matches!(pty, Ty::Unit | Ty::Bot) {
            if !is_trivial(&x.c) {
                self.emit(format!("(void)({});", x.c));
            }
        } else {
            let c = self.conv(&x, &vt, &pty);
            self.emit(format!("{name} = {c};"));
        }
    }

    /// A scalar local's store. A Float is left pending unchecked (`Pend`)
    /// unless its value reads the local itself (its recomputation would
    /// read the new value); a pending value that reads this local, or was
    /// stored in it, is checked before the write.
    fn store_scalar(&mut self, var: VarId, name: &str, v: &Expr) {
        let place = Place::Local(var);
        let float = self.inst.vars[var] == Ty::Float;
        let x = if float { self.ex_raw(v) } else { self.ex(v) };
        let mut reads = Vec::new();
        places_read(v, &mut reads);
        let x = if reads.contains(&place) {
            self.force(x)
        } else {
            x
        };
        self.flush_where(|q| q.var == var || q.reads.contains(&place));
        self.emit(format!("{name} = {};", x.c));
        if x.chk.is_some() || !x.deps.is_empty() {
            self.pend_seq += 1;
            self.pending.push(Pend {
                id: self.pend_seq,
                var,
                depth: self.depth,
                stmts: x.chk.map(|k| k.stmts).unwrap_or_default(),
                deps: x.deps,
                reads,
            });
        }
    }

    fn bin(&mut self, op: Op, a: &Expr, b: &Expr, ty: &Ty, ln: Where) -> V {
        use Op::*;
        let (at, bt) = (self.ty(a), self.ty(b));
        let lazy = *ty == Ty::Float && matches!(op, Add | Sub | Mul | Div);
        // `+ - *` take unchecked operands; `/` checks its numerator first,
        // so a division by zero never comes before an earlier overflow.
        let x = if lazy && op != Div {
            self.ex_raw(a)
        } else {
            self.ex(a)
        };
        // Computed here, before the right side runs, as olang orders it;
        // and checked here when the right side could fail first.
        let x = self.spill(x, &at);
        let x = if x.chk.is_some() && self.fallible(b) {
            self.force(x)
        } else {
            x
        };
        let y = if lazy && op != Div {
            self.ex_raw(b)
        } else {
            self.ex(b)
        };
        let y = if y.owned || matches!(bt, Ty::Opt(_)) {
            self.spill(y, &bt)
        } else {
            y
        };
        if at == Ty::Bot || bt == Ty::Bot {
            return V::plain("0");
        }
        if !matches!(op, Eq | Ne) && (matches!(at, Ty::Dyn(_)) || matches!(bt, Ty::Dyn(_))) {
            return self.dyn_bin(op, x, &at, y, &bt, ty, ln);
        }
        // An operand that may be `()` raises olang's type error when it is
        // (`==` answers instead).
        let (x, y, at, bt) =
            if !matches!(op, Eq | Ne) && (matches!(at, Ty::Opt(_)) || matches!(bt, Ty::Opt(_))) {
                let (x, y) = self.unwrap_pair(crate::infer::op_symbol(op), x, &at, y, &bt, ln);
                (x, y, at.base().clone(), bt.base().clone())
            } else {
                (x, y, at, bt)
            };
        if at == Ty::Bot || bt == Ty::Bot {
            return V::plain("0");
        }
        // `/` by zero fails here: pending checks first.
        let y = if lazy && op == Div && !self.pending.is_empty() {
            let y = self.spill(y, &bt);
            self.guard(&format!("{} == 0.0", y.c));
            y
        } else {
            y
        };
        let f = |v: &V, t: &Ty| -> String {
            if *t == Ty::Int {
                format!("((double)({}))", v.c)
            } else {
                v.c.clone()
            }
        };
        let out = match op {
            Add | Sub | Mul | Div | Mod => match ty {
                Ty::Int => {
                    let (ra, rb) = (self.int_range(a), self.int_range(b));
                    if matches!(op, Add | Sub | Mul) && fits_i64(range_op(op, ra, rb)) {
                        // Both operands' ranges are known and the result
                        // cannot leave Int's: no check can fail.
                        let sym = crate::infer::op_symbol(op);
                        V::plain(format!(
                            "((int64_t)((uint64_t)({}) {sym} (uint64_t)({})))",
                            x.c, y.c
                        ))
                    } else if let (Mul, Some(k)) = (
                        op,
                        constant_of(rb).or(constant_of(ra)).filter(|k| k.abs() >= 2),
                    ) {
                        // A product with a constant overflows exactly when
                        // the other factor is outside one range: a compare
                        // the C compiler can fold into what follows, where
                        // the overflow flag of a multiply stops it.
                        let other = if constant_of(rb) == Some(k) {
                            &x.c
                        } else {
                            &y.c
                        };
                        let (lo, hi) = mul_range(k);
                        V::plain(format!(
                            "ol_imul_k({other}, {}, {}, {}, {ln})",
                            i64_lit(k),
                            i64_lit(lo),
                            i64_lit(hi)
                        ))
                    } else {
                        let name =
                            ["ol_iadd", "ol_isub", "ol_imul", "ol_idiv", "ol_imod"][op as usize];
                        V::plain(format!("{name}({}, {}, {ln})", x.c, y.c))
                    }
                }
                Ty::Float if lazy => {
                    let name = ["ol_fadd", "ol_fsub", "ol_fmul", "ol_fdiv"][op as usize];
                    let (xc, yc) = (f(&x, &at), f(&y, &bt));
                    let mut deps = x.deps.clone();
                    deps.extend(y.deps.iter().copied());
                    let raw = match op {
                        Div => format!("ol_fdiv_raw({xc}, {yc}, {ln})"),
                        _ => format!("({xc} {} {yc})", crate::infer::op_symbol(op)),
                    };
                    // The checked recomputation: each side's own, then this
                    // operation, checked.
                    let mut stmts = Vec::new();
                    let mut side = |v: &V, c: String| match &v.chk {
                        Some(k) => {
                            stmts.extend(k.stmts.iter().cloned());
                            k.name.clone()
                        }
                        None => c,
                    };
                    let xr = side(&x, xc);
                    let yr = side(&y, yc);
                    self.tmp += 1;
                    let name_c = format!("c{}", self.tmp);
                    stmts.push(format!("double {name_c} = {name}({xr}, {yr}, {ln});"));
                    V {
                        c: raw,
                        owned: false,
                        chk: Some(Chk {
                            stmts,
                            name: name_c,
                        }),
                        deps,
                    }
                }
                Ty::Float => V::plain(format!("ol_fmod({}, {}, {ln})", f(&x, &at), f(&y, &bt))),
                Ty::Str => {
                    let t = self.temp(ty, &format!("ol_str_concat({}, {})", x.c, y.c));
                    V::new(t, true)
                }
                // Lists of other item kinds than the sum's: each item
                // converted into a new list.
                Ty::List(e)
                    if [&at, &bt]
                        .iter()
                        .any(|t| matches!(t, Ty::List(f) if **f != Ty::Bot && *t != ty)) =>
                {
                    // the operands are released after, with every other kind's
                    let _ = e;
                    self.list_add_conv(&x.c, &at, &y.c, &bt, ty)
                }
                Ty::List(e) if **e == Ty::Bit && x.owned => {
                    self.emit(format!("{} = ol_blist_extend({}, {});", x.c, x.c, y.c));
                    self.drop_v(&y);
                    return V::new(x.c, true);
                }
                Ty::List(e) if **e == Ty::Bit => {
                    let t = self.temp(ty, &format!("ol_blist_concat({}, {})", x.c, y.c));
                    V::new(t, true)
                }
                Ty::List(e) if x.owned => {
                    // The left list is a temporary no one else holds:
                    // extended in place.
                    self.emit(format!(
                        "{} = ol_list_extend({}, {}, {});",
                        x.c,
                        x.c,
                        y.c,
                        e.is_heap() as i32
                    ));
                    self.drop_v(&y);
                    return V::new(x.c, true);
                }
                Ty::List(e) => {
                    let t = self.temp(
                        ty,
                        &format!("ol_list_concat({}, {}, {})", x.c, y.c, e.is_heap() as i32),
                    );
                    V::new(t, true)
                }
                _ => V::plain("0"),
            },
            Eq | Ne | Lt | Le | Gt | Ge => {
                let sym = crate::infer::op_symbol(op);
                let c = match (&at, &bt) {
                    _ if matches!(op, Eq | Ne) => {
                        let c = self.g.eq_code(&x.c, &at, &y.c, &bt);
                        if op == Ne { format!("(!{c})") } else { c }
                    }
                    (Ty::Int, Ty::Int) | (Ty::Float, Ty::Float) | (Ty::Bool, Ty::Bool) => {
                        format!("({} {sym} {})", x.c, y.c)
                    }
                    (Ty::Int, Ty::Float) => format!("(ol_cmp_if({}, {}) {sym} 0)", x.c, y.c),
                    (Ty::Float, Ty::Int) => format!("(0 {sym} ol_cmp_if({}, {}))", y.c, x.c),
                    (Ty::Str, Ty::Str) if matches!(op, Eq | Ne) => {
                        format!(
                            "({}ol_str_eq({}, {}))",
                            if op == Ne { "!" } else { "" },
                            x.c,
                            y.c
                        )
                    }
                    (Ty::Str, Ty::Str) => format!("(ol_str_cmp({}, {}) {sym} 0)", x.c, y.c),
                    (Ty::Unit, Ty::Unit) => (if op == Eq { "true" } else { "false" }).to_string(),
                    // Values of different kinds are never equal.
                    _ => (if op == Ne { "true" } else { "false" }).to_string(),
                };
                if x.owned || y.owned {
                    let t = self.temp(&Ty::Bool, &c);
                    self.drop_v(&x);
                    self.drop_v(&y);
                    return V::plain(t);
                }
                V::plain(c)
            }
        };
        if out.owned {
            self.drop_v(&x);
            self.drop_v(&y);
        }
        out
    }

    /// The cases of an operand of kind `t` held in `c`: a test, the kind
    /// it is then, and its value as that kind.
    fn cases(t: &Ty, c: &str) -> Vec<(String, Ty, String)> {
        match t {
            Ty::Dyn(ms) => ms
                .iter()
                .map(|m| {
                    let cls = dyn_tag(m).unwrap_or(0);
                    let v = if *m == Ty::Unit {
                        "0".to_string()
                    } else {
                        slot_read(m, &format!("{c}->f[0]"))
                    };
                    (format!("ol_dyn_class({c}) == {cls}"), m.clone(), v)
                })
                .collect(),
            Ty::Opt(inner) => {
                let (has, v) = opt_parts(inner, c);
                vec![
                    (has.clone(), (**inner).clone(), v),
                    (format!("!{has}"), Ty::Unit, "0".to_string()),
                ]
            }
            t => vec![("1".to_string(), t.clone(), c.to_string())],
        }
    }

    /// `x op y` where either may be of several kinds (`infer::dyn_pair`):
    /// one case per pair of kinds, each the typed operation on them, or
    /// olang's type error.
    fn dyn_bin(&mut self, op: Op, x: V, at: &Ty, y: V, bt: &Ty, ty: &Ty, ln: Where) -> V {
        let x = self.force(x);
        let x = self.spill(x, at);
        let y = self.force(y);
        let y = self.spill(y, bt);
        let r = self.temp(ty, zero(ty));
        let sym = crate::infer::op_symbol(op);
        let mut first = true;
        for (cx, mx, vx) in Self::cases(at, &x.c) {
            for (cy, my, vy) in Self::cases(bt, &y.c) {
                self.emit(format!(
                    "{}if ({cx} && {cy}) {{",
                    if first { "" } else { "else " }
                ));
                first = false;
                self.depth += 1;
                match crate::infer::dyn_pair(op, &mx, &my).flatten() {
                    Some(rt) => {
                        let v = self.scalar_op(op, &vx, &mx, &vy, &my, &rt, ln);
                        let c = self.conv(&v, &rt, ty);
                        self.emit(format!("{r} = {c};"));
                    }
                    None => {
                        let (n1, n2) = (mx.type_name(), my.type_name());
                        // A String and a number added: olang's own advice.
                        if op == Op::Add
                            && (mx == Ty::Str || my == Ty::Str)
                            && (mx.numeric() || my.numeric())
                        {
                            self.emit(format!(
                                "OL_AT({ln}); ol_fail_type(\"cannot add {n1} and {n2}; use to_string(...) to convert\");"
                            ));
                        } else {
                            self.emit(format!(
                                "OL_AT({ln}); ol_fail_binop(\"{sym}\", \"{n1}\", \"{n2}\");"
                            ));
                        }
                    }
                }
                self.depth -= 1;
                self.emit("}");
            }
        }
        self.drop_v(&x);
        self.drop_v(&y);
        V::new(r, ty.is_heap())
    }

    /// An operation on two values of known scalar or String kinds whose
    /// result olang gives kind `rt`; every check made where it runs.
    /// `x + y` of lists (borrowed) into a new list of kind `ty`, each item
    /// converted to its item kind.
    fn list_add_conv(&mut self, x: &str, at: &Ty, y: &str, bt: &Ty, ty: &Ty) -> V {
        let e = elem(ty);
        let r = self.temp(
            ty,
            &format!("ol_list_new({x}->len + {y}->len, {})", e.is_heap() as i32),
        );
        for (v, t) in [(x, at), (y, bt)] {
            let Ty::List(fe) = t else { continue };
            if **fe == Ty::Bot {
                continue;
            }
            self.tmp += 1;
            let k = format!("k{}", self.tmp);
            self.emit(format!("for (int64_t {k} = 0; {k} < {v}->len; {k}++) {{"));
            let item = V::new(slot_read(fe, &format!("{v}->data[{k}]")), false);
            let c = self.conv(&item, fe, &e);
            self.emit(format!("    ol_list_push({r}, {});", slot_make(&e, &c)));
            self.emit("}");
        }
        V::new(r, true)
    }

    fn scalar_op(&mut self, op: Op, x: &str, xt: &Ty, y: &str, yt: &Ty, rt: &Ty, ln: Where) -> V {
        use Op::*;
        let f = |c: &str, t: &Ty| {
            if *t == Ty::Int {
                format!("((double)({c}))")
            } else {
                c.to_string()
            }
        };
        let sym = crate::infer::op_symbol(op);
        match op {
            Add | Sub | Mul | Div | Mod => match rt {
                Ty::Int => {
                    let name = ["ol_iadd", "ol_isub", "ol_imul", "ol_idiv", "ol_imod"][op as usize];
                    V::plain(format!("{name}({x}, {y}, {ln})"))
                }
                Ty::Float => {
                    let name = ["ol_fadd", "ol_fsub", "ol_fmul", "ol_fdiv", "ol_fmod"][op as usize];
                    V::plain(format!("{name}({}, {}, {ln})", f(x, xt), f(y, yt)))
                }
                Ty::List(e) => {
                    if [xt, yt]
                        .iter()
                        .any(|t| matches!(t, Ty::List(f) if **f != Ty::Bot && *t != rt))
                    {
                        return self.list_add_conv(x, xt, y, yt, rt);
                    }
                    let t = self.temp(
                        rt,
                        &format!("ol_list_concat({x}, {y}, {})", e.is_heap() as i32),
                    );
                    V::new(t, true)
                }
                _ => {
                    let t = self.temp(rt, &format!("ol_str_concat({x}, {y})"));
                    V::new(t, true)
                }
            },
            _ => V::plain(match (xt, yt) {
                (Ty::Int, Ty::Float) => format!("(ol_cmp_if({x}, {y}) {sym} 0)"),
                (Ty::Float, Ty::Int) => format!("(0 {sym} ol_cmp_if({y}, {x}))"),
                (Ty::Str, Ty::Str) => format!("(ol_str_cmp({x}, {y}) {sym} 0)"),
                _ => format!("({x} {sym} {y})"),
            }),
        }
    }

    fn builtin(&mut self, b: Builtin, args: &[Expr], ty: &Ty, ln: Where) -> V {
        use Builtin::*;
        let mut vals = Vec::new();
        let mut tys = Vec::new();
        for a in args {
            let t = self.ty(a);
            let v = self.ex(a);
            let v = self.spill(v, &t);
            vals.push(v);
            tys.push(t);
        }
        if tys.contains(&Ty::Bot) {
            return V::plain("0");
        }
        let x = vals.first().map(|v| v.c.clone()).unwrap_or_default();
        let out = match b {
            Println | Print => {
                self.tmp += 1;
                let buf = format!("b{}", self.tmp);
                self.emit(format!("ol_buf {buf} = {{0}};"));
                for (i, (v, t)) in vals.iter().zip(&tys).enumerate() {
                    if i > 0 {
                        self.emit(format!("ol_buf_put(&{buf}, \" \", 1);"));
                    }
                    self.put(&buf, v, t);
                }
                self.emit(format!("ol_out(&{buf}, {});", b == Println));
                V::plain("0")
            }
            ToString => match &tys[0] {
                Ty::Int => self.owned_temp(ty, format!("ol_str_of_int({x})")),
                Ty::Float => self.owned_temp(ty, format!("ol_str_of_float({x})")),
                Ty::Bool => self.owned_temp(ty, format!("ol_str_of_bool({x})")),
                Ty::Str => self.owned_temp(ty, format!("(ol_str *)ol_retain({x})")),
                t => {
                    self.tmp += 1;
                    let buf = format!("b{}", self.tmp);
                    self.emit(format!("ol_buf {buf} = {{0}};"));
                    let t = t.clone();
                    self.put(&buf, &vals[0], &t);
                    self.owned_temp(ty, format!("ol_buf_finish(&{buf})"))
                }
            },
            ToInt => match &tys[0] {
                Ty::Float => V::plain(format!("ol_to_int_f({x}, {ln})")),
                _ => V::plain(x),
            },
            ToFloat => match &tys[0] {
                Ty::Int => V::plain(format!("((double)({x}))")),
                Ty::Opt(inner) => {
                    let (has, val) = opt_parts(inner, &x);
                    self.emit(format!(
                        "if (OL_UNLIKELY(!{has})) {{ OL_AT({ln}); ol_fail_type(\"to_float: cannot convert value to float\"); }}"
                    ));
                    match **inner {
                        Ty::Int => V::plain(format!("((double)({val}))")),
                        _ => V::plain(val),
                    }
                }
                _ => V::plain(x),
            },
            Len if matches!(tys[0], Ty::Opt(_)) => {
                self.emit(format!(
                    "if (OL_UNLIKELY(!{x})) {{ OL_AT({ln}); ol_fail_type(\"len: argument must be a list, string, or tuple\"); }}"
                ));
                match tys[0].base() {
                    Ty::Str => self.scalar_temp(&Ty::Int, format!("ol_str_len({x})")),
                    _ => self.scalar_temp(&Ty::Int, format!("{x}->len")),
                }
            }
            Len => match &tys[0] {
                Ty::Str => self.scalar_temp(&Ty::Int, format!("ol_str_len({x})")),
                Ty::Tuple(ts) => V::plain(format!("INT64_C({})", ts.len())),
                _ => match args[0].kind {
                    K::Read(p) if self.hoisted_of(p).is_some() => {
                        V::plain(self.hoisted_of(p).unwrap().1)
                    }
                    _ => self.scalar_temp(&Ty::Int, format!("{x}->len")),
                },
            },
            Abs => match &tys[0] {
                Ty::Int => V::plain(format!("ol_iabs({x}, {ln})")),
                _ => V::plain(format!("fabs({x})")),
            },
            Min | Max => {
                let y = &vals[1].c;
                let cmp = if b == Min { "<" } else { ">" };
                V::plain(format!("(({x}) {cmp} ({y}) ? ({x}) : ({y}))"))
            }
            Sqrt => V::plain(format!("ol_sqrt((double)({x}), {ln})")),
            Sin => V::plain(format!("sin((double)({x}))")),
            Cos => V::plain(format!("cos((double)({x}))")),
            MathF(i) => {
                let m = &crate::ir::MATH_F[i as usize];
                let d = self.temp(&Ty::Float, &as_double(&x, &tys[0]));
                if let Some((cond, msg)) = m.domain {
                    self.emit(format!(
                        "if (OL_UNLIKELY({})) {{ OL_AT({ln}); ol_fail({}); }}",
                        cond.replace('X', &d),
                        c_string(msg)
                    ));
                }
                let c =
                    m.c.replace("DEG", &float_lit(1f64.to_degrees()))
                        .replace("RAD", &float_lit(1f64.to_radians()))
                        .replace('X', &d);
                self.scalar_temp(&Ty::Float, format!("ol_mfin(\"{}\", {c}, {ln})", m.name))
            }
            TypeOf => match &tys[0] {
                Ty::Dyn(_) => {
                    let n = self.temp(&Ty::Str, "NULL");
                    self.emit(format!("{{ const char *s_ = ol_dyn_name({x}); {n} = ol_str_new(s_, (int64_t)strlen(s_)); }}"));
                    V::new(n, true)
                }
                Ty::Opt(inner) => {
                    let (has, _) = opt_parts(inner, &x);
                    let (a, u) = (self.g.lit(&type_name(inner)), self.g.lit("Unit"));
                    V::plain(format!("({has} ? {a} : {u})"))
                }
                t => {
                    let l = self.g.lit(&type_name(t));
                    V::plain(l)
                }
            },
            Concat => unreachable!("generated as `+`"),
            Head | Tail => {
                let msg = if b == Head {
                    "head: cannot get head of empty list"
                } else {
                    "tail: cannot get tail of empty list"
                };
                self.emit(format!(
                    "if (OL_UNLIKELY({x}->len == 0)) {{ OL_AT({ln}); ol_fail({}); }}",
                    c_string(msg)
                ));
                let et = elem(&tys[0]);
                if b == Tail {
                    self.owned_temp(ty, format!("ol_list_range({x}, 1, {x}->len)"))
                } else if et == Ty::Bot {
                    V::plain("0")
                } else if et.is_heap() {
                    self.owned_temp(ty, format!("({})ol_retain({x}->data[0].p)", cty(&et)))
                } else {
                    self.scalar_temp(ty, slot_read(&et, &format!("{x}->data[0]")))
                }
            }
            MapMerge => match (&tys[0], &tys[1]) {
                (Ty::Map(a), _) if **a == Ty::Bot => {
                    let c = self.own_str(&vals[1], &tys[1]);
                    vals[1].owned = false;
                    self.owned_temp(ty, c)
                }
                (_, Ty::Map(c)) if **c == Ty::Bot => {
                    let c = self.own_str(&vals[0], &tys[0]);
                    vals[0].owned = false;
                    self.owned_temp(ty, c)
                }
                _ => {
                    let own = self.own_str(&vals[0], &tys[0]);
                    vals[0].owned = false;
                    let l = self.temp(ty, &format!("ol_map_own({own})"));
                    self.emit(format!("ol_map_merge({l}, {});", vals[1].c));
                    V::new(l, true)
                }
            },
            Unwrap => {
                let Ty::Res(ok, err) = &tys[0] else {
                    unreachable!()
                };
                let (ok, err) = ((**ok).clone(), (**err).clone());
                // olang's message shows the error as a list shows it
                self.tmp += 1;
                let b = format!("b{}", self.tmp);
                let shown = self.g.put_code(
                    &format!("&{b}"),
                    &slot_read(&err, &format!("{x}->f[0]")),
                    &err,
                    false,
                );
                self.emit(format!(
                    "if (OL_UNLIKELY({x}->shape != {SHAPE_OK})) {{ ol_buf {b} = {{0}}; ol_buf_put(&{b}, \"Unwrap failed on error: \", 24); {shown} OL_AT({ln}); ol_fail(ol_buf_finish(&{b})->data); }}"
                ));
                if ok == Ty::Bot {
                    V::plain("0")
                } else if ok.is_heap() {
                    self.owned_temp(
                        ty,
                        format!(
                            "({})ol_retain({})",
                            cty(&ok),
                            slot_read(&ok, &format!("{x}->f[0]"))
                        ),
                    )
                } else {
                    self.scalar_temp(ty, slot_read(&ok, &format!("{x}->f[0]")))
                }
            }
            IsOk => V::plain(format!("({x}->shape == {SHAPE_OK})")),
            IsErr => V::plain(format!("({x}->shape != {SHAPE_OK})")),
            AssertFail(k) => {
                let n = if k <= crate::ir::ASSERT_NE { 2 } else { 1 };
                self.tmp += 1;
                let b = format!("b{}", self.tmp);
                let mut code = format!("ol_buf {b} = {{0}}; ");
                if let Some(m) = vals.get(n) {
                    code += &format!("ol_buf_str(&{b}, {});", m.c);
                } else {
                    let put = |g: &mut Gen, i: usize| {
                        g.put_code(&format!("&{b}"), &vals[i].c, &tys[i], false)
                    };
                    let lit = |s: &str| format!("ol_buf_put(&{b}, {}, {});", c_string(s), s.len());
                    match k {
                        crate::ir::ASSERT_EQ | crate::ir::ASSERT_NE => {
                            code += &lit("Assertion failed: ");
                            code += &put(self.g, 0);
                            code += &lit(if k == crate::ir::ASSERT_EQ {
                                " != "
                            } else {
                                " == "
                            });
                            code += &put(self.g, 1);
                        }
                        crate::ir::ASSERT => code += &lit("Assertion failed: condition is false"),
                        crate::ir::ASSERT_TRUE => {
                            code += &lit("Assertion failed: expected true, got ");
                            code += &put(self.g, 0);
                        }
                        _ => {
                            code += &lit("Assertion failed: expected false, got ");
                            code += &put(self.g, 0);
                        }
                    }
                }
                self.emit(format!(
                    "{{ {code} OL_AT({ln}); ol_fail(ol_buf_finish(&{b})->data); }}"
                ));
                V::plain("0")
            }
            StrPad(start) => self.owned_temp(
                ty,
                format!(
                    "ol_str_pad({x}, {}, {}, {}, {ln})",
                    vals[1].c, vals[2].c, start as i32
                ),
            ),
            StrFixed => {
                let (n, int) = match &tys[0] {
                    Ty::Int => ("0.0".to_string(), x.clone()),
                    _ => (x.clone(), "0".to_string()),
                };
                self.owned_temp(
                    ty,
                    format!(
                        "ol_str_fixed({}, {n}, {int}, {}, {ln})",
                        (tys[0] == Ty::Int) as i32,
                        vals[1].c
                    ),
                )
            }
            StrLines => self.owned_temp(ty, format!("ol_str_lines({x})")),
            StrLastIndexOf => {
                self.scalar_temp(ty, format!("ol_str_last_index_of({x}, {})", vals[1].c))
            }
            ColUnique => {
                let kind = match elem(&tys[0]) {
                    Ty::Str => 2,
                    Ty::Bool => 1,
                    _ => 0,
                };
                self.owned_temp(ty, format!("ol_list_unique({x}, {kind})"))
            }
            Clamp if *ty == Ty::Int => {
                let (lo, hi) = (&vals[1].c, &vals[2].c);
                let t = self.temp(&Ty::Int, &format!("({x} < {lo} ? {lo} : {x})"));
                V::plain(format!("({t} > {hi} ? {hi} : {t})"))
            }
            Clamp => {
                let (a, lo, hi) = (
                    as_double(&x, &tys[0]),
                    as_double(&vals[1].c, &tys[1]),
                    as_double(&vals[2].c, &tys[2]),
                );
                self.scalar_temp(&Ty::Float, format!("fmin(fmax({a}, {lo}), {hi})"))
            }
            UnwrapOr => {
                let Ty::Res(ok, _) = &tys[0] else {
                    unreachable!()
                };
                let ok = (**ok).clone();
                let r = self.temp(ty, zero(ty));
                if ok != Ty::Bot {
                    self.emit(format!("if ({x}->shape == {SHAPE_OK}) {{"));
                    let part = V::plain(slot_read(&ok, &format!("{x}->f[0]")));
                    let c = self.conv(&part, &ok, ty);
                    self.emit(format!("    {r} = {c};"));
                    if vals[1].owned {
                        self.emit(format!("    ol_release({});", vals[1].c));
                    }
                    self.emit("} else {");
                }
                let d = self.conv(&vals[1], &tys[1], ty);
                self.emit(format!("    {r} = {d};"));
                if ok != Ty::Bot {
                    self.emit("}");
                }
                vals[1].owned = false;
                V::new(r, ty.is_heap())
            }
            MathPow if *ty == Ty::Int => {
                self.scalar_temp(&Ty::Int, format!("ol_ipow({x}, {}, {ln})", vals[1].c))
            }
            MathPow => {
                let (a, c) = (as_double(&x, &tys[0]), as_double(&vals[1].c, &tys[1]));
                self.scalar_temp(
                    &Ty::Float,
                    format!("ol_mfin(\"math.pow\", pow({a}, {c}), {ln})"),
                )
            }
            MathAtan2 => {
                let (a, c) = (as_double(&x, &tys[0]), as_double(&vals[1].c, &tys[1]));
                self.scalar_temp(&Ty::Float, format!("atan2({a}, {c})"))
            }
            MathLog => {
                let (a, c) = (as_double(&x, &tys[0]), as_double(&vals[1].c, &tys[1]));
                self.scalar_temp(&Ty::Float, format!("ol_mlog({a}, {c}, {ln})"))
            }
            MathSign => match &tys[0] {
                Ty::Int => V::plain(format!(
                    "(({x}) > 0 ? INT64_C(1) : ({x}) < 0 ? INT64_C(-1) : INT64_C(0))"
                )),
                _ => V::plain(format!(
                    "(({x}) > 0.0 ? INT64_C(1) : ({x}) < 0.0 ? INT64_C(-1) : INT64_C(0))"
                )),
            },
            MathGcd => self.scalar_temp(&Ty::Int, format!("ol_gcd({x}, {}, {ln})", vals[1].c)),
            MathLcm => self.scalar_temp(&Ty::Int, format!("ol_lcm({x}, {}, {ln})", vals[1].c)),
            MathFactorial => self.scalar_temp(&Ty::Int, format!("ol_factorial({x}, {ln})")),
            MathIntOp(id) => {
                let y = vals
                    .get(1)
                    .map_or("INT64_C(0)".to_string(), |v| v.c.clone());
                self.scalar_temp(&Ty::Int, format!("ol_int_op({id}, {x}, {y}, {ln})"))
            }
            Round | Floor | Ceil | Trunc => match &tys[0] {
                Ty::Int => V::plain(x),
                _ => {
                    let (n, f) = match b {
                        Round => ("round", "round"),
                        Floor => ("floor", "floor"),
                        Ceil => ("ceil", "ceil"),
                        _ => ("trunc", "trunc"),
                    };
                    V::plain(format!("ol_whole(\"{n}\", {x}, {f}({x}), {ln})"))
                }
            },
            MonotonicMs => self.scalar_temp(&Ty::Int, "ol_monotonic_ms()".to_string()),
            ColSet => {
                let et = elem(ty);
                let own = self.own_str(&vals[0], &tys[0]);
                let l = self.temp(ty, &format!("ol_list_own({own})"));
                let vc = self.own_str(&vals[2], &tys[2]);
                if et.is_heap() {
                    self.emit(format!("{l}->heap = 1;"));
                }
                self.emit(format!(
                    "ol_list_put({l}, {}, {}, false, {ln});",
                    vals[1].c,
                    slot_make(&et, &vc)
                ));
                // The first argument's own count went into the result.
                vals[0].owned = false;
                if vals[2].owned {
                    vals[2].owned = false;
                }
                V::new(l, true)
            }
            ColFilled => {
                let et = elem(ty);
                let n = &vals[0].c;
                self.emit(format!(
                    "if ({n} < 0) {{ OL_AT({ln}); ol_fail_filled({n}); }}"
                ));
                let l = self.temp(ty, &format!("ol_list_new({n}, {})", et.is_heap() as i32));
                let c = if et.is_heap() {
                    format!("ol_retain({})", vals[1].c)
                } else {
                    vals[1].c.clone()
                };
                self.emit(format!(
                    "for (int64_t i_ = 0; i_ < {n}; i_++) ol_list_push({l}, {});",
                    slot_make(&et, &c)
                ));
                V::new(l, true)
            }
            MapGet => self.read_entry(&vals[0], &tys[0], None, Some((&vals[1], &tys[1])), ty),
            MapHas => {
                let (suffix, kc) = self.key_c(&vals[1], &tys[1]);
                self.scalar_temp(&Ty::Bool, format!("(ol_map_find_{suffix}({x}, {kc}) >= 0)"))
            }
            MapGetOr => {
                let Ty::Map(v) = &tys[0] else { unreachable!() };
                let ot = Ty::opt((**v).clone());
                let got = self.read_entry(&vals[0], &tys[0], None, Some((&vals[1], &tys[1])), &ot);
                let r = self.temp(ty, zero(ty));
                match &ot {
                    Ty::Opt(inner) => {
                        let (h, val) = opt_parts(inner, &got.c);
                        let c = self.conv(
                            &V {
                                c: val,
                                owned: got.owned,
                                chk: None,
                                deps: Vec::new(),
                            },
                            inner,
                            ty,
                        );
                        self.emit(format!("if ({h}) {{"));
                        self.emit(format!("    {r} = {c};"));
                        if vals[2].owned {
                            self.emit(format!("    ol_release({});", vals[2].c));
                        }
                        self.emit("} else {");
                        let d = self.conv(&vals[2], &tys[2], ty);
                        self.emit(format!("    {r} = {d};"));
                        self.emit("}");
                    }
                    _ => {
                        let d = self.conv(&vals[2], &tys[2], ty);
                        self.emit(format!("{r} = {d};"));
                    }
                }
                vals[2].owned = false;
                V::new(r, ty.is_heap())
            }
            MapSet => {
                let et = elem(ty);
                let own = self.own_str(&vals[0], &tys[0]);
                let l = self.temp(ty, &format!("ol_map_own({own})"));
                if let Some(var) = self.moving.take() {
                    self.emit(format!("v{var} = NULL;"));
                }
                let vc = self.conv(&vals[2], &tys[2], &et);
                let vc = self.spill(V::plain(vc), &et);
                let (k, kt) = (V::new(vals[1].c.clone(), vals[1].owned), tys[1].clone());
                self.map_put(&l, &k, &kt, &vc.c, &et);
                vals[0].owned = false;
                vals[1].owned = false;
                vals[2].owned = false;
                V::new(l, true)
            }
            MapRemove => {
                let own = self.own_str(&vals[0], &tys[0]);
                let (suffix, kc) = self.key_c(&vals[1], &tys[1]);
                let l = self.temp(ty, &format!("ol_map_without_{suffix}({own}, {kc})"));
                vals[0].owned = false;
                V::new(l, true)
            }
            MapLen => self.scalar_temp(&Ty::Int, format!("{x}->len")),
            MapKeys => self.owned_temp(ty, format!("ol_map_keys({x})")),
            MapValues => self.owned_temp(ty, format!("ol_map_values({x})")),
            // Through `higher_order` and `with_function`.
            MapList | Filter | Fold | Find | Any | All | ColSortBy => V::plain("0"),
            StrLength => self.scalar_temp(&Ty::Int, format!("ol_str_len({x})")),
            StrIsEmpty => V::plain(format!("({x}->len == 0)")),
            StrTrim => self.owned_temp(ty, format!("ol_str_trim({x}, 1, 1)")),
            StrTrimStart => self.owned_temp(ty, format!("ol_str_trim({x}, 1, 0)")),
            StrTrimEnd => self.owned_temp(ty, format!("ol_str_trim({x}, 0, 1)")),
            StrChars => self.owned_temp(ty, format!("ol_str_chars({x})")),
            StrParseInt => self.owned_temp(ty, format!("ol_str_parse_int({x})")),
            StrContains => self.scalar_temp(
                &Ty::Bool,
                format!("(ol_str_find({x}, {}, 0) >= 0)", vals[1].c),
            ),
            StrStarts => self.scalar_temp(&Ty::Bool, format!("ol_str_starts({x}, {})", vals[1].c)),
            StrEnds => self.scalar_temp(&Ty::Bool, format!("ol_str_ends({x}, {})", vals[1].c)),
            StrSplit => self.owned_temp(ty, format!("ol_str_split({x}, {}, 1)", vals[1].c)),
            Split => self.owned_temp(ty, format!("ol_str_split({x}, {}, 0)", vals[1].c)),
            StrIndexOf => self.scalar_temp(ty, format!("ol_str_index_of({x}, {})", vals[1].c)),
            StrCount => self.scalar_temp(&Ty::Int, format!("ol_str_count({x}, {})", vals[1].c)),
            StrSubstring => {
                let (a, b) = (&vals[1].c, &vals[2].c);
                self.emit(format!(
                    "if (OL_UNLIKELY({a} < 0 || {b} < 0)) {{ OL_AT({ln}); ol_fail_negative(\"str.substring: position\", {a} < 0 ? {a} : {b}); }}"
                ));
                self.owned_temp(ty, format!("ol_str_substring({x}, {a}, {b})"))
            }
            StrCharAt => {
                let i = &vals[1].c;
                self.emit(format!(
                    "if (OL_UNLIKELY({i} < 0)) {{ OL_AT({ln}); ol_fail_negative(\"str.char_at: position\", {i}); }}"
                ));
                self.owned_temp(ty, format!("ol_str_char_at({x}, {i})"))
            }
            StrReplace => self.owned_temp(
                ty,
                format!("ol_str_replace({x}, {}, {})", vals[1].c, vals[2].c),
            ),
            StrRepeat => {
                self.emit(format!("OL_AT({ln});"));
                self.owned_temp(ty, format!("ol_str_repeat({x}, {})", vals[1].c))
            }
            StrJoin => self.owned_temp(ty, format!("ol_str_join({x}, {})", vals[1].c)),
            Join => {
                let et = elem(&tys[0]);
                self.tmp += 1;
                let (buf, k) = (format!("b{}", self.tmp), format!("k{}", self.tmp));
                self.emit(format!("ol_buf {buf} = {{0}};"));
                self.emit(format!("for (int64_t {k} = 0; {k} < {x}->len; {k}++) {{"));
                self.emit(format!(
                    "    if ({k}) ol_buf_put(&{buf}, {s}->data, {s}->len);",
                    s = vals[1].c
                ));
                let item = slot_read(&et, &format!("{x}->data[{k}]"));
                let put = self.g.put_code(&format!("&{buf}"), &item, &et, true);
                self.emit(format!("    {put}"));
                self.emit("}");
                self.owned_temp(ty, format!("ol_buf_finish(&{buf})"))
            }
            Contains | ColIndexOf => {
                let et = elem(&tys[0]);
                let y = &vals[1].c;
                self.tmp += 1;
                let (r, k) = (format!("r{}", self.tmp), format!("k{}", self.tmp));
                self.emit(format!("int64_t {r} = -1;"));
                let item = slot_read(&et, &format!("{x}->data[{k}]"));
                let eq = match et {
                    Ty::Str => format!("ol_str_eq({item}, {y})"),
                    Ty::Bot => "0".to_string(),
                    _ => format!("({item} == {y})"),
                };
                self.emit(format!(
                    "for (int64_t {k} = 0; {k} < {x}->len; {k}++) if ({eq}) {{ {r} = {k}; break; }}"
                ));
                if b == Contains {
                    V::plain(format!("({r} >= 0)"))
                } else {
                    self.scalar_temp(
                        ty,
                        format!("({r} >= 0 ? (ol_opt){{1, {{.i = {r}}}}} : (ol_opt){{0}})"),
                    )
                }
            }
            First | Last => {
                if tys[0] == Ty::Str {
                    self.owned_temp(ty, format!("ol_str_end_char({x}, {})", (b == First) as i32))
                } else {
                    let et = elem(&tys[0]);
                    let at = if b == First {
                        "0".to_string()
                    } else {
                        format!("{x}->len - 1")
                    };
                    if et == Ty::Bot {
                        V::plain(zero(ty))
                    } else if et.is_heap() {
                        self.owned_temp(
                            ty,
                            format!(
                                "({x}->len ? ({})ol_retain({x}->data[{at}].p) : NULL)",
                                cty(&et)
                            ),
                        )
                    } else {
                        self.scalar_temp(
                            ty,
                            format!("({x}->len ? (ol_opt){{1, {x}->data[{at}]}} : (ol_opt){{0}})"),
                        )
                    }
                }
            }
            Reverse => self.owned_temp(ty, format!("ol_list_reversed({x})")),
            Sort => {
                let kind = match elem(&tys[0]) {
                    Ty::Float => 1,
                    Ty::Str => 2,
                    _ => 0,
                };
                self.owned_temp(ty, format!("ol_list_sorted({x}, NULL, {kind})"))
            }
            Sum => {
                self.tmp += 1;
                let (s, k) = (format!("s{}", self.tmp), format!("k{}", self.tmp));
                self.emit(format!("int64_t {s} = 0;"));
                if elem(&tys[0]) == Ty::Int {
                    self.emit(format!(
                        "for (int64_t {k} = 0; {k} < {x}->len; {k}++) if (OL_UNLIKELY(__builtin_add_overflow({s}, {x}->data[{k}].i, &{s}))) {{ OL_AT({ln}); ol_fail(\"sum: integer overflow\"); }}"
                    ));
                }
                V::plain(s)
            }
            Range => {
                self.emit(format!("OL_AT({ln});"));
                let c = match vals.len() {
                    1 => format!("ol_range_list(0, {x}, 1, 1)"),
                    2 => format!("ol_range_list({x}, {}, 1, 2)", vals[1].c),
                    _ => format!("ol_range_list({x}, {}, {}, 3)", vals[1].c, vals[2].c),
                };
                self.owned_temp(ty, c)
            }
            Enumerate => {
                let et = elem(&tys[0]);
                if et == Ty::Bot {
                    self.owned_temp(ty, "ol_list_new(0, 1)".to_string())
                } else {
                    let l = self.temp(ty, &format!("ol_list_new({x}->len, 1)"));
                    self.tmp += 1;
                    let (k, t) = (format!("k{}", self.tmp), format!("p{}", self.tmp));
                    let mask = if et.is_heap() { 2 } else { 0 };
                    self.emit(format!("for (int64_t {k} = 0; {k} < {x}->len; {k}++) {{"));
                    self.emit(format!(
                        "    ol_rec *{t} = ol_rec_new(2, UINT64_C({mask}), -1);"
                    ));
                    self.emit(format!("    {t}->f[0].i = {k};"));
                    if et.is_heap() {
                        self.emit(format!("    {t}->f[1].p = ol_retain({x}->data[{k}].p);"));
                    } else {
                        self.emit(format!("    {t}->f[1] = {x}->data[{k}];"));
                    }
                    self.emit(format!("    ol_list_push({l}, (ol_slot){{.p = {t}}});"));
                    self.emit("}");
                    V::new(l, true)
                }
            }
            Take | Drop => {
                let n = &vals[1].c;
                let who = if b == Take { "take" } else { "skip" };
                self.emit(format!(
                    "if (OL_UNLIKELY({n} < 0)) {{ OL_AT({ln}); ol_fail_type(\"{who}: second argument must be a non-negative integer\"); }}"
                ));
                if b == Take {
                    self.owned_temp(ty, format!("ol_list_range({x}, 0, {n})"))
                } else {
                    self.owned_temp(ty, format!("ol_list_range({x}, {n}, {x}->len)"))
                }
            }
            ColSlice => {
                let (a, c) = (&vals[1].c, &vals[2].c);
                self.emit(format!(
                    "if (OL_UNLIKELY({a} < 0)) {{ OL_AT({ln}); ol_fail_negative(\"col.slice: from\", {a}); }}"
                ));
                self.emit(format!(
                    "if (OL_UNLIKELY({c} < 0)) {{ OL_AT({ln}); ol_fail_negative(\"col.slice: to\", {c}); }}"
                ));
                self.owned_temp(ty, format!("ol_list_range({x}, {a}, {c})"))
            }
        };
        for v in &vals {
            self.drop_v(v);
        }
        out
    }

    /// The leading arguments of a call to a function value: the call
    /// depth, then its captures, read out of the closure `c`.
    fn closure_args(&self, c: &str, caps: &[Ty]) -> Vec<String> {
        let depth = self.callee_depth();
        let mut out = vec![depth.to_string()];
        for (i, t) in caps.iter().enumerate() {
            out.push(slot_read(t, &format!("{c}->f[{i}]")));
        }
        out
    }

    /// A condition's value as a C bool: a `Dyn` that is not a Bool at run
    /// time raises olang's condition error.
    fn cond(&mut self, e: &Expr, ln: Where) -> V {
        if matches!(self.ty(e), Ty::Dyn(_)) {
            self.dyn_bool(e, ln, "ol_fail_cond(ol_dyn_name(X))")
        } else {
            self.ex(e)
        }
    }

    /// The Bool in `e`, a `Dyn`; `fail` (with `X` for the value) raised
    /// when it holds another kind.
    fn dyn_bool(&mut self, e: &Expr, ln: Where, fail: &str) -> V {
        let at = self.ty(e);
        let x = self.ex(e);
        let x = self.spill(x, &at);
        let fail = fail.replace('X', &x.c);
        self.emit(format!(
            "if (OL_UNLIKELY(ol_dyn_class({}) != 3)) {{ OL_AT({ln}); {fail}; }}",
            x.c
        ));
        let b = self.temp(&Ty::Bool, &slot_read(&Ty::Bool, &format!("{}->f[0]", x.c)));
        self.drop_v(&x);
        V::plain(b)
    }

    /// A call to this same instance in tail position: the new arguments
    /// (owned, for a heap one) replace the parameters and the function
    /// starts again at `ol_top`, as a `return` leaves it.
    fn tail_call(&mut self, args: &[Expr], vals: Vec<V>) -> V {
        let func = match self.inst.func {
            Some(f) => &self.g.p.funcs[f],
            None => unreachable!("the top level makes no tail call"),
        };
        let params = func.params.clone();
        let pts = self.inst.args.clone();
        let mut news = Vec::new();
        for ((a, v), (&p, pt)) in args.iter().zip(&vals).zip(params.iter().zip(&pts)) {
            let at = self.ty(a);
            let c = self.conv(v, &at, pt);
            self.tmp += 1;
            let n = format!("tn{}", self.tmp);
            self.emit(format!("{} {n} = {c};", cty(pt)));
            news.push((p, pt.clone(), n));
        }
        for h in self.held.clone().iter().rev() {
            self.emit(format!("ol_release({h});"));
        }
        self.flush_all();
        for (p, pt, n) in news {
            if pt.is_heap() {
                self.emit(format!("ol_release(ol_tp{p}); ol_tp{p} = {n}; v{p} = {n};"));
            } else {
                self.emit(format!("v{p} = {n};"));
            }
        }
        self.restarts = true;
        self.emit("goto ol_top;");
        V::plain("0")
    }

    /// A call of instance `target` with these C arguments: its result, a
    /// count the caller owns when it is a heap value. A call that would go
    /// too deep never enters: it fails here, at the statement that makes
    /// it, with its callers' frames, as under `olang run`.
    /// An operation on a value of several kinds: the operand evaluated,
    /// then the operation compiled once for each kind it may be (or
    /// olang's error, or `()`), chosen by the kind it is.
    fn split(&mut self, e: &Expr) -> V {
        let sp = self.inst.splits[&e.id].clone();
        let op = children(e)
            .into_iter()
            .find(|c| c.id == sp.operand)
            .expect("the split operand is a child");
        let ln = Where(e.line);
        let at = self.ty(op);
        let x = self.ex(op);
        let x = self.spill(x, &at);
        let ty = self.ty(e);
        let r = if matches!(ty, Ty::Unit | Ty::Bot) {
            None
        } else {
            Some(self.temp(&ty, zero(&ty)))
        };
        self.emit(format!("switch (ol_dyn_class({})) {{", x.c));
        for (m, case) in &sp.cases {
            self.emit(format!("case {}: {{", dyn_tag(m).unwrap_or(0)));
            self.depth += 1;
            match case {
                Case::Kind(t) => {
                    let val = if *m == Ty::Unit {
                        V::plain("NULL")
                    } else {
                        V::plain(slot_read(m, &format!("{}->f[0]", x.c)))
                    };
                    self.over.insert(op.id, (m.clone(), Some(val)));
                    self.over.insert(e.id, (t.clone(), None));
                    let v = self.ex(e);
                    self.over.remove(&op.id);
                    self.over.remove(&e.id);
                    match &r {
                        Some(r) if *t != Ty::Bot => {
                            let c = self.conv(&v, t, &ty);
                            self.emit(format!("{r} = {c};"));
                        }
                        _ => self.drop_v(&v),
                    }
                }
                Case::Unit => {
                    if let Some(r) = &r {
                        let c = self.conv(&V::plain("0"), &Ty::Unit, &ty);
                        self.emit(format!("{r} = {c};"));
                    }
                }
                Case::Fail(msg) => {
                    self.emit(format!("OL_AT({ln}); ol_fail_type({});", c_string(msg)));
                }
            }
            self.emit("break;");
            self.depth -= 1;
            self.emit("}");
        }
        self.emit("default: break;");
        self.emit("}");
        self.drop_v(&x);
        match r {
            Some(r) => V::new(r, ty.is_heap()),
            None => V::plain("0"),
        }
    }

    fn call_inst(&mut self, target: usize, mut cargs: Vec<String>, ln: Where) -> V {
        let handing = std::mem::take(&mut self.handing);
        // the C arguments start with the call depth
        if let Some(k) = self.g.own_param[target]
            && !handing
            && k + 1 < cargs.len()
        {
            cargs[k + 1] = format!("ol_retain({})", cargs[k + 1]);
        }
        if self.inst.func.is_some() {
            self.emit(format!(
                "if (OL_UNLIKELY(d_ >= OL_MAX_DEPTH - 1)) {{ OL_AT({ln}); ol_fail_depth(); }}"
            ));
        }
        self.note_call(target + 1, ln);
        let call = format!("{}({})", self.g.fname(target), cargs.join(", "));
        let rt = self.g.t.insts[target].ret.clone();
        if matches!(rt, Ty::Unit | Ty::Bot) {
            self.emit(format!("{call};"));
            V::plain("0")
        } else {
            let t = self.temp(&rt, &call);
            V::new(t, rt.is_heap())
        }
    }

    /// `map(xs, f)`, `filter(xs, f)` and `fold(xs, init, f)`: a loop over
    /// the list calling `f`'s instance directly.
    /// An error in a callee with no statements of its own is placed at
    /// the statement that called it: note which, before the call.
    fn note_site(&mut self, target: usize, ln: Where) {
        let callee = &self.g.p.funcs[self.g.t.insts[target].func.unwrap()];
        if !callee.located && self.located() {
            let at = self.callee_depth();
            self.emit(format!("ol_site[{at}] = {};", crate::report::c_place(ln.0)));
        }
    }

    /// Where the function being written calls `callee` (its number in
    /// `ol_fn`, 0 a lambda written inline), for the frames of an error.
    fn note_call(&mut self, callee: usize, ln: Where) {
        if self.g.island && self.inst.func.is_some() && self.inlined.is_empty() {
            self.calls.entry(callee).or_default().insert(ln.0);
        }
    }

    /// The call depth of what the code being written calls.
    fn callee_depth(&self) -> &'static str {
        if self.inst.func.is_none() && self.inlined.is_empty() {
            "0"
        } else {
            "d_ + 1"
        }
    }

    /// Whether the code being written is in statements of its own
    /// function's, or of the lambda written inline around it.
    fn located(&self) -> bool {
        match (self.inlined.last(), self.inst.func) {
            (Some(&located), _) => located,
            (None, Some(f)) => self.g.p.funcs[f].located,
            (None, None) => true,
        }
    }

    fn higher_order(&mut self, e: &Expr, b: Builtin, args: &[Expr], ty: &Ty, ln: Where) -> V {
        let mut vals = Vec::new();
        let mut tys = Vec::new();
        for a in args {
            let t = self.ty(a);
            let v = self.ex(a);
            vals.push(self.spill(v, &t));
            tys.push(t);
        }
        let drop_all = |me: &mut Self, vals: &[V]| {
            for v in vals {
                me.drop_v(v);
            }
        };
        if tys.contains(&Ty::Bot) || *ty == Ty::Bot {
            drop_all(self, &vals);
            return V::plain("0");
        }
        let (l, lt) = (vals[0].c.clone(), tys[0].clone());
        let et = elem(&lt);
        let target = self.inst.calls.get(&e.id).copied();
        if let Some(target) = target {
            self.note_site(target, ln);
        }
        let fi = vals.len() - 1;
        let caps = match &tys[fi] {
            Ty::Fun(_, caps) => caps.clone(),
            _ => Vec::new(),
        };
        let f = vals[fi].c.clone();
        self.tmp += 1;
        let k = format!("k{}", self.tmp);
        let out = match b {
            Builtin::MapList | Builtin::Filter => {
                let out_e = elem(ty);
                let heap = out_e.is_heap() as i32;
                let r = self.temp(ty, &format!("ol_list_new({l}->len, {heap})"));
                if let Some(target) = target {
                    self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                    self.depth += 1;
                    let x = slot_read(&et, &format!("{l}->data[{k}]"));
                    let x = self.temp(&et, &x);
                    let mut cargs = self.closure_args(&f, &caps);
                    cargs.push(x.clone());
                    let got = self.call_inst(target, cargs, ln);
                    let rt = self.g.t.insts[target].ret.clone();
                    if b == Builtin::MapList {
                        if rt != Ty::Bot {
                            let c = self.conv(&got, &rt, &out_e);
                            self.emit(format!("ol_list_push({r}, {});", slot_make(&out_e, &c)));
                        }
                    } else if rt == Ty::Bool {
                        let keep = if et.is_heap() {
                            format!("ol_retain({x})")
                        } else {
                            x.clone()
                        };
                        self.emit(format!(
                            "if ({}) ol_list_push({r}, {});",
                            got.c,
                            slot_make(&et, &keep)
                        ));
                    }
                    self.depth -= 1;
                    self.emit("}");
                }
                V::new(r, true)
            }
            _ => {
                let init = V::new(vals[1].c.clone(), vals[1].owned);
                let c = self.conv(&init, &tys[1], ty);
                let acc = self.temp(ty, &c);
                vals[1].owned = false;
                if let Some(target) = target {
                    self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                    self.depth += 1;
                    let x = slot_read(&et, &format!("{l}->data[{k}]"));
                    let mut cargs = self.closure_args(&f, &caps);
                    // an accumulator the step owns is handed over: it is
                    // replaced by what the step answers
                    let handed = self.g.own_param[target] == Some(cargs.len() - 1)
                        && rt_is(self, target, ty);
                    cargs.push(acc.clone());
                    cargs.push(x);
                    self.handing = handed;
                    let got = self.call_inst(target, cargs, ln);
                    let rt = self.g.t.insts[target].ret.clone();
                    if rt != Ty::Bot {
                        let c = self.conv(&got, &rt, ty);
                        if handed {
                            self.emit(format!("{acc} = {c};"));
                        } else if ty.is_heap() {
                            self.emit(format!(
                                "{{ {t} next = {c}; ol_release({acc}); {acc} = next; }}",
                                t = cty(ty)
                            ));
                        } else {
                            self.emit(format!("{acc} = {c};"));
                        }
                    }
                    self.depth -= 1;
                    self.emit("}");
                }
                V::new(acc, ty.is_heap())
            }
        };
        drop_all(self, &vals);
        out
    }

    /// `find`, `any`, `all` and `col.sort_by`: a loop over the list
    /// calling the function's instance directly.
    fn with_function(&mut self, e: &Expr, b: Builtin, args: &[Expr], ty: &Ty, ln: Where) -> V {
        let mut vals = Vec::new();
        let mut tys = Vec::new();
        for a in args {
            let t = self.ty(a);
            let v = self.ex(a);
            vals.push(self.spill(v, &t));
            tys.push(t);
        }
        if tys.contains(&Ty::Bot) || *ty == Ty::Bot {
            for v in &vals {
                self.drop_v(v);
            }
            return V::plain("0");
        }
        let (l, et) = (vals[0].c.clone(), elem(&tys[0]));
        let caps = match &tys[1] {
            Ty::Fun(_, caps) => caps.clone(),
            _ => Vec::new(),
        };
        let f = vals[1].c.clone();
        let target = self.inst.calls.get(&e.id).copied();
        if let Some(target) = target {
            self.note_site(target, ln);
        }
        // the function's frames are left out of a report that places the
        // error here, but for a call written at the top level
        let unlisted = (target.is_some() && self.callee_depth() != "0")
            .then(|| format!("ol_unlisted[{}]", self.callee_depth()));
        if let Some(mark) = &unlisted {
            self.emit(format!("{mark} = true;"));
        }
        self.tmp += 1;
        let k = format!("k{}", self.tmp);
        let call = |me: &mut Self, target: usize| -> V {
            let x = slot_read(&et, &format!("{l}->data[{k}]"));
            let mut cargs = me.closure_args(&f, &caps);
            cargs.push(x);
            me.call_inst(target, cargs, ln)
        };
        let out = match b {
            Builtin::Find => {
                let r = self.temp(ty, zero(ty));
                if let Some(target) = target {
                    self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                    self.depth += 1;
                    let got = call(self, target);
                    let found = if et.is_heap() {
                        format!("ol_retain({l}->data[{k}].p)")
                    } else {
                        format!("(ol_opt){{1, {l}->data[{k}]}}")
                    };
                    self.emit(format!("if ({}) {{ {r} = {found}; break; }}", got.c));
                    self.depth -= 1;
                    self.emit("}");
                }
                V::new(r, ty.is_heap())
            }
            Builtin::Any | Builtin::All => {
                let all = b == Builtin::All;
                let r = self.temp(&Ty::Bool, if all { "true" } else { "false" });
                if let Some(target) = target {
                    self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                    self.depth += 1;
                    let got = call(self, target);
                    let stop = if all {
                        format!("!{}", got.c)
                    } else {
                        got.c.clone()
                    };
                    self.emit(format!("if ({stop}) {{ {r} = {}; break; }}", !all));
                    self.depth -= 1;
                    self.emit("}");
                }
                V::plain(r)
            }
            _ => {
                // The keys first (each computed once), then a stable sort.
                let kt = target
                    .map(|t| self.g.t.insts[t].ret.clone())
                    .unwrap_or(Ty::Bot);
                if let Some(target) = target.filter(|_| kt != Ty::Bot) {
                    let keys = self.temp(
                        &Ty::List(Box::new(kt.clone())),
                        &format!("ol_list_new({l}->len, {})", kt.is_heap() as i32),
                    );
                    self.emit(format!("for (int64_t {k} = 0; {k} < {l}->len; {k}++) {{"));
                    self.depth += 1;
                    let got = call(self, target);
                    let c = self.conv(&got, &kt, &kt);
                    self.emit(format!("ol_list_push({keys}, {});", slot_make(&kt, &c)));
                    self.depth -= 1;
                    self.emit("}");
                    let kind = match kt {
                        Ty::Float => 1,
                        Ty::Str => 2,
                        _ => 0,
                    };
                    let r = self.temp(ty, &format!("ol_list_sorted({l}, {keys}, {kind})"));
                    self.emit(format!("ol_release({keys});"));
                    V::new(r, true)
                } else {
                    self.owned_temp(ty, format!("ol_list_range({l}, 0, {l}->len)"))
                }
            }
        };
        if let Some(mark) = &unlisted {
            self.emit(format!("{mark} = false;"));
        }
        for v in &vals {
            self.drop_v(v);
        }
        out
    }

    /// A part `x` (of kind `ty`) read out of the structure `ov`: borrowed
    /// while a variable holds `ov`, its own count when `ov` is a temporary.
    fn borrowed_part(&mut self, ov: V, x: String, ty: &Ty) -> V {
        if ov.owned {
            let c = if ty.is_heap() {
                format!("({})ol_retain({x})", cty(ty))
            } else {
                x
            };
            let t = self.temp(ty, &c);
            self.drop_v(&ov);
            V::new(t, ty.is_heap())
        } else if ty.is_heap() || matches!(ty, Ty::Opt(_)) {
            let t = self.temp(ty, &x);
            V::plain(t)
        } else {
            V::plain(x)
        }
    }

    /// A record of `n` slots, of shape `shape`, holding the values of
    /// `parts` (each with its slot's kind), evaluated in order; `slot_of`
    /// gives a part's slot.
    fn make_rec(
        &mut self,
        parts: &[(&Expr, Ty)],
        n: usize,
        shape: i32,
        slot_of: impl Fn(usize) -> usize,
    ) -> V {
        let mut kinds = vec![Ty::Bot; n];
        for (i, (_, t)) in parts.iter().enumerate() {
            kinds[slot_of(i)] = t.clone();
        }
        self.make_rec_kinds(parts, &kinds, shape, slot_of)
    }

    fn make_rec_kinds(
        &mut self,
        parts: &[(&Expr, Ty)],
        kinds: &[Ty],
        shape: i32,
        slot_of: impl Fn(usize) -> usize,
    ) -> V {
        let mut vals = Vec::with_capacity(parts.len());
        for (v, t) in parts {
            let vt = self.ty(v);
            let x = self.ex(v);
            if vt == Ty::Bot {
                for done in &vals {
                    let done: &V = done;
                    self.drop_v(done);
                }
                return V::plain("0");
            }
            let c = self.conv(&x, &vt, t);
            let c = self.spill(V::plain(c), t);
            vals.push(V::new(c.c, t.is_heap()));
        }
        let mask = slots_mask(kinds.iter());
        let r = self.temp(
            &Ty::Tuple(Vec::new()),
            &format!("ol_rec_new({}, UINT64_C({mask}), {shape})", kinds.len()),
        );
        for (i, (v, (_, t))) in vals.iter().zip(parts).enumerate() {
            self.emit(format!("{r}->f[{}] = {};", slot_of(i), slot_make(t, &v.c)));
        }
        V::new(r, true)
    }

    /// `r?`: the value inside `Ok`; an `Err` is the function's result (at
    /// the top level, olang's error).
    fn try_op(&mut self, v: &Expr, ty: &Ty) -> V {
        let rt = self.ty(v);
        let x = self.ex(v);
        let Ty::Res(_, err) = &rt else {
            return V::plain("0");
        };
        let x = self.spill(x, &rt);
        self.flush_all();
        self.emit(format!("if ({}->shape == {SHAPE_ERR}) {{", x.c));
        self.depth += 1;
        if self.inst.func.is_none() {
            self.emit(format!(
                "OL_AT({}); ol_fail_plain(\"'?' propagated an Err outside of a function\");",
                // olang reports this one with no place in the source
                Where(0)
            ));
        } else {
            let ret = self.inst.ret.clone();
            let c = self.conv(&x, &Ty::Res(Box::new(Ty::Bot), err.clone()), &ret);
            self.emit(format!("ol_r = {c};"));
            for h in self.held.clone().iter().rev() {
                self.emit(format!("ol_release({h});"));
            }
            self.emit("goto ol_exit;");
        }
        self.depth -= 1;
        self.emit("}");
        if *ty == Ty::Bot {
            self.drop_v(&x);
            return V::plain("0");
        }
        let part = slot_read(ty, &format!("{}->f[0]", x.c));
        self.borrowed_part(x, part, ty)
    }

    fn match_expr(
        &mut self,
        var: VarId,
        value: &Expr,
        arms: &[Arm],
        valued: bool,
        ty: &Ty,
        ln: Where,
    ) -> V {
        let place = Place::Local(var);
        self.store(place, value);
        let (sc, st) = self.place(place);
        if st == Ty::Bot {
            return V::plain("0");
        }
        self.flush_all();
        let want = valued && !matches!(ty, Ty::Unit | Ty::Bot);
        let r = if want {
            Some(self.temp(ty, zero(ty)))
        } else {
            None
        };
        self.tmp += 1;
        let end = format!("m{}_end", self.tmp);
        for arm in arms {
            let test = self.pat_test(&arm.pat, &sc, &st);
            if test == "0" {
                continue;
            }
            self.emit(format!("if ({test}) {{"));
            self.depth += 1;
            self.pat_bind(&arm.pat, &sc, &st);
            let mut opened = 0;
            if let Some(g) = &arm.guard {
                let gv = self.ex(g);
                let gc = if self.ty(g) == Ty::Bot {
                    "0".to_string()
                } else {
                    gv.c
                };
                self.emit(format!("if ({gc}) {{"));
                self.depth += 1;
                opened = 1;
            }
            let bt = self.ty(&arm.body);
            match &r {
                Some(r) if bt != Ty::Bot => {
                    let v = self.ex(&arm.body);
                    let c = self.conv(&v, &bt, ty);
                    self.emit(format!("{r} = {c};"));
                }
                _ => self.statement(&arm.body),
            }
            self.flush_all();
            self.emit(format!("goto {end};"));
            for _ in 0..opened {
                self.depth -= 1;
                self.emit("}");
            }
            self.depth -= 1;
            self.emit("}");
        }
        self.emit(format!(
            "OL_AT({ln}); ol_fail_plain(\"Pattern match failed\");"
        ));
        self.emit_raw(format!("{end}:;"));
        if st.is_heap() {
            self.emit(format!("ol_release({sc}); {sc} = NULL;"));
        }
        match r {
            Some(r) => V::new(r, ty.is_heap()),
            None => V::plain("0"),
        }
    }

    /// A C condition: whether the value `c` (of kind `t`) matches `p`.
    /// `c` is read more than once.
    fn pat_test(&mut self, p: &Pat, c: &str, t: &Ty) -> String {
        match (p, t) {
            (Pat::Wild | Pat::Bind(_), _) => "1".into(),
            (_, Ty::Bot) => "0".into(),
            (Pat::Unit, Ty::Unit) => "1".into(),
            (Pat::Unit, Ty::Opt(inner)) => format!("(!{})", opt_parts(inner, c).0),
            (Pat::Or(ps), _) => {
                let alts: Vec<String> = ps.iter().map(|q| self.pat_test(q, c, t)).collect();
                format!("({})", alts.join(" || "))
            }
            (_, Ty::Opt(inner)) => {
                let (has, val) = opt_parts(inner, c);
                let inner_test = self.pat_test(p, &val, inner);
                format!("({has} && {inner_test})")
            }
            (Pat::Unit, Ty::Dyn(_)) => format!("(!{c})"),
            (_, Ty::Dyn(ms)) => {
                let mut alts = Vec::new();
                for m in ms.clone() {
                    if m == Ty::Unit {
                        continue;
                    }
                    let test = self.pat_test(p, &slot_read(&m, &format!("{c}->f[0]")), &m);
                    if test != "0" {
                        alts.push(format!(
                            "(ol_dyn_class({c}) == {} && {test})",
                            dyn_tag(&m).unwrap_or(0)
                        ));
                    }
                }
                if alts.is_empty() {
                    "0".into()
                } else {
                    format!("({})", alts.join(" || "))
                }
            }
            (Pat::Int(n), Ty::Int) => format!("({c} == INT64_C({n}))"),
            (Pat::Range { lo, hi, inclusive }, Ty::Int) => format!(
                "({c} >= INT64_C({lo}) && {c} {} INT64_C({hi}))",
                if *inclusive { "<=" } else { "<" }
            ),
            (Pat::Bool(b), Ty::Bool) => format!("({c} == {b})"),
            (Pat::Str(s), Ty::Str) => {
                let l = self.g.lit(s);
                format!("ol_str_eq({c}, {l})")
            }
            (Pat::Tuple(ps), Ty::Tuple(ts)) if ps.len() == ts.len() => {
                let parts: Vec<String> = ps
                    .iter()
                    .zip(ts)
                    .enumerate()
                    .map(|(i, (q, u))| self.pat_test(q, &slot_read(u, &format!("{c}->f[{i}]")), u))
                    .collect();
                all(&parts)
            }
            (Pat::Tuple(ps), Ty::List(e)) => {
                let mut parts = vec![format!("({c}->len == {})", ps.len())];
                for (i, q) in ps.iter().enumerate() {
                    parts.push(self.pat_test(q, &slot_read(e, &format!("{c}->data[{i}]")), e));
                }
                all(&parts)
            }
            (Pat::List { items, rest }, Ty::List(e)) => {
                let cmp = if rest.is_some() { ">=" } else { "==" };
                let mut parts = vec![format!("({c}->len {cmp} {})", items.len())];
                for (i, q) in items.iter().enumerate() {
                    parts.push(self.pat_test(q, &slot_read(e, &format!("{c}->data[{i}]")), e));
                }
                all(&parts)
            }
            (Pat::Ok(q), Ty::Res(a, _)) => {
                let inner = self.pat_test(q, &slot_read(a, &format!("{c}->f[0]")), a);
                format!("({c}->shape == {SHAPE_OK} && {inner})")
            }
            (Pat::Err(q), Ty::Res(_, b)) => {
                let inner = self.pat_test(q, &slot_read(b, &format!("{c}->f[0]")), b);
                format!("({c}->shape == {SHAPE_ERR} && {inner})")
            }
            (Pat::Variant(en, v, ps), Ty::Enum(name, vs))
                if *name == self.g.p.enums[*en].name && ps.len() == vs[*v].1.len() =>
            {
                let mut parts = vec![format!("({c}->shape == {v})")];
                for (i, (q, u)) in ps.iter().zip(&vs[*v].1).enumerate() {
                    parts.push(self.pat_test(q, &slot_read(u, &format!("{c}->f[{i}]")), u));
                }
                all(&parts)
            }
            (Pat::Fields(ps), Ty::Struct(_, fs) | Ty::Rec(fs)) => {
                let mut parts = Vec::new();
                for (n, q) in ps {
                    let Some(i) = field_index(fs, n) else {
                        return "0".into();
                    };
                    let u = &fs[i].1;
                    parts.push(self.pat_test(q, &slot_read(u, &format!("{c}->f[{i}]")), u));
                }
                all(&parts)
            }
            _ => "0".into(),
        }
    }

    /// Bind the names of `p`, which `c` (of kind `t`) is known to match.
    fn pat_bind(&mut self, p: &Pat, c: &str, t: &Ty) {
        match (p, t) {
            (_, Ty::Bot) | (Pat::Wild, _) => {}
            (Pat::Bind(v), _) => {
                let vt = self.inst.vars[*v].clone();
                if vt != Ty::Bot {
                    self.bind_var(*v, &vt, V::plain(c.to_string()), t);
                }
            }
            (_, Ty::Opt(inner)) => {
                let (_, val) = opt_parts(inner, c);
                self.pat_bind(p, &val, inner);
            }
            (_, Ty::Dyn(ms)) => {
                for m in ms.clone() {
                    if m == Ty::Unit {
                        continue;
                    }
                    let slot = slot_read(&m, &format!("{c}->f[0]"));
                    if self.pat_test(p, &slot, &m) == "0" {
                        continue;
                    }
                    self.emit(format!(
                        "if (ol_dyn_class({c}) == {}) {{",
                        dyn_tag(&m).unwrap_or(0)
                    ));
                    self.depth += 1;
                    self.pat_bind(p, &slot, &m);
                    self.depth -= 1;
                    self.emit("}");
                }
            }
            (Pat::Tuple(ps), Ty::Tuple(ts)) => {
                for (i, (q, u)) in ps.iter().zip(ts).enumerate() {
                    self.pat_bind(q, &slot_read(u, &format!("{c}->f[{i}]")), u);
                }
            }
            (Pat::Tuple(ps), Ty::List(e)) => {
                for (i, q) in ps.iter().enumerate() {
                    self.pat_bind(q, &slot_read(e, &format!("{c}->data[{i}]")), e);
                }
            }
            (Pat::List { items, rest }, Ty::List(e)) => {
                for (i, q) in items.iter().enumerate() {
                    self.pat_bind(q, &slot_read(e, &format!("{c}->data[{i}]")), e);
                }
                if let Some(Some(v)) = rest {
                    let vt = self.inst.vars[*v].clone();
                    let sl = V::new(format!("ol_list_slice({c}, {})", items.len()), true);
                    self.bind_var(*v, &vt, sl, t);
                }
            }
            (Pat::Ok(q), Ty::Res(a, _)) => {
                self.pat_bind(q, &slot_read(a, &format!("{c}->f[0]")), a)
            }
            (Pat::Err(q), Ty::Res(_, b)) => {
                self.pat_bind(q, &slot_read(b, &format!("{c}->f[0]")), b)
            }
            (Pat::Variant(_, v, ps), Ty::Enum(_, vs)) => {
                for (i, (q, u)) in ps.iter().zip(&vs[*v].1).enumerate() {
                    self.pat_bind(q, &slot_read(u, &format!("{c}->f[{i}]")), u);
                }
            }
            (Pat::Fields(ps), Ty::Struct(_, fs) | Ty::Rec(fs)) => {
                for (n, q) in ps {
                    if let Some(i) = field_index(fs, n) {
                        let u = &fs[i].1;
                        self.pat_bind(q, &slot_read(u, &format!("{c}->f[{i}]")), u);
                    }
                }
            }
            _ => {}
        }
    }

    /// Store `x` (of kind `from`) in the local `v` of kind `vt`.
    fn bind_var(&mut self, v: VarId, vt: &Ty, x: V, from: &Ty) {
        let c = self.conv(&x, from, vt);
        if vt.is_heap() {
            self.emit(format!(
                "{{ {t} old = v{v}; v{v} = {c}; ol_release(old); }}",
                t = cty(vt)
            ));
        } else {
            self.emit(format!("v{v} = {c};"));
        }
    }

    fn owned_temp(&mut self, ty: &Ty, c: String) -> V {
        let t = self.temp(ty, &c);
        V::new(t, true)
    }

    fn scalar_temp(&mut self, ty: &Ty, c: String) -> V {
        let t = self.temp(ty, &c);
        V::plain(t)
    }
}

/// The conjunction of C conditions.
fn all(parts: &[String]) -> String {
    let parts: Vec<&String> = parts.iter().filter(|p| *p != "1").collect();
    if parts.is_empty() {
        return "1".into();
    }
    if parts.iter().any(|p| *p == "0") {
        return "0".into();
    }
    format!(
        "({})",
        parts
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>()
            .join(" && ")
    )
}

/// A name or a literal: reading it twice costs nothing and changes nothing.
/// The largest finite double: `!(fabs(x) <= FLOAT_MAX)` is true exactly
/// for inf, -inf and NaN.
const FLOAT_MAX: &str = "1.7976931348623157e308";

fn is_trivial(c: &str) -> bool {
    let c = c.trim();
    c == "0"
        || c == "true"
        || c == "false"
        || c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        || c.starts_with("INT64_C(")
        || c.starts_with("(&ol_lit")
        || (c.starts_with('(') && c[1..c.len() - 1].parse::<f64>().is_ok())
}

/// The calls to function `f` with all `n` of its arguments in tail
/// position of `e`, a function's body: `if` branches, a block's last
/// item, `match` arms and `return`'s value, where `olang run` restarts
/// the frame instead of nesting a call (its `eval_tail_expr`).
fn tail_self_calls(e: &Expr, f: FnId, n: usize, out: &mut std::collections::HashSet<usize>) {
    match &e.kind {
        K::If { then, els, .. } => {
            tail_self_calls(then, f, n, out);
            if let Some(x) = els {
                tail_self_calls(x, f, n, out);
            }
        }
        K::Block(items) => {
            if let Some(last) = items.last() {
                tail_self_calls(last, f, n, out);
            }
        }
        K::Match { arms, .. } => {
            for arm in arms {
                tail_self_calls(&arm.body, f, n, out);
            }
        }
        K::Return(Some(v)) => tail_self_calls(v, f, n, out),
        K::Call(g, args) if *g == f && args.len() == n => {
            out.insert(e.id);
        }
        _ => {}
    }
}

/// A C test that `c`, a `Dyn` of members `ms`, holds a kind `d` admits.
fn dyn_fits(d: &Decl, ms: &[Ty], c: &str) -> String {
    let alts: Vec<String> = ms
        .iter()
        .filter(|m| fits(d, m))
        .map(|m| format!("ol_dyn_class({c}) == {}", dyn_tag(m).unwrap_or(0)))
        .collect();
    if alts.is_empty() {
        "0".into()
    } else {
        alts.join(" || ")
    }
}

/// The member of a `Dyn` of kinds `ms` that a value of kind `t` is boxed
/// as: the one of its class that holds it.
fn member_for(ms: &[Ty], t: &Ty) -> Ty {
    ms.iter()
        .find(|m| {
            *m == t
                || (dyn_class(m) == dyn_class(t) && crate::infer::join(m, t).as_ref() == Some(*m))
        })
        .cloned()
        .unwrap_or_else(|| t.clone())
}

/// The names olang gives the kinds of several (by their numbers) that its
/// class does not name: a struct's or enum's, a function's.
fn dyn_tag_names(t: &Typed) -> String {
    fn walk(t: &Ty, out: &mut std::collections::BTreeMap<i32, String>) {
        match t {
            Ty::Dyn(ms) => {
                for m in ms {
                    if dyn_class(m).is_some_and(|c| c >= 10) {
                        out.insert(dyn_tag(m).unwrap_or(0), m.type_name());
                    }
                    walk(m, out);
                }
            }
            Ty::List(e) | Ty::Map(e) | Ty::Opt(e) => walk(e, out),
            Ty::Tuple(ts) => ts.iter().for_each(|x| walk(x, out)),
            Ty::Rec(fs) | Ty::Struct(_, fs) => fs.iter().for_each(|(_, x)| walk(x, out)),
            Ty::Res(a, b) => {
                walk(a, out);
                walk(b, out);
            }
            _ => {}
        }
    }
    let mut names = std::collections::BTreeMap::new();
    for inst in &t.insts {
        for x in inst
            .vars
            .iter()
            .chain(&inst.exprs)
            .chain(&inst.args)
            .chain(std::iter::once(&inst.ret))
        {
            walk(x, &mut names);
        }
    }
    for x in &t.globals {
        walk(x, &mut names);
    }
    let mut out =
        String::from("static const char *ol_dyn_tag_name(int32_t tag) {\n    switch (tag) {\n");
    for (k, n) in names {
        out.push_str(&format!("    case {k}: return {};\n", c_string(&n)));
    }
    out.push_str("    default: return NULL;\n    }\n}\n");
    out
}

/// Every child expression of `e`, in evaluation order.
/// Whether a fold's step `target` answers the accumulator's own kind, so
/// its answer can take the handed-over accumulator's place as it is.
fn rt_is(fg: &FnGen, target: usize, ty: &Ty) -> bool {
    fg.g.t.insts[target].ret == *ty
}

/// Finds the instances that own a map parameter (`Gen::own_param`): a
/// lambda's first parameter after its captures, or a function's first,
/// whose body reads it and then hands it to `map_set` (`handover_marks`).
/// A function that restarts itself by a tail call keeps borrowing.
fn owned_accumulators(g: &mut Gen, reach: &BTreeSet<usize>) {
    let mut n_caps: HashMap<FnId, usize> = HashMap::new();
    fn lambdas(e: &Expr, out: &mut HashMap<FnId, usize>) {
        if let K::Lambda(f, caps) = &e.kind {
            out.insert(*f, caps.len());
        }
        for c in children(e) {
            lambdas(c, out);
        }
    }
    lambdas(&g.p.main.body, &mut n_caps);
    for f in &g.p.funcs {
        lambdas(&f.body, &mut n_caps);
    }
    for &i in reach {
        let inst = &g.t.insts[i];
        let Some(f) = inst.func else { continue };
        let func = &g.p.funcs[f];
        let k = n_caps.get(&f).copied().unwrap_or(0);
        if k >= func.params.len() || !matches!(inst.args.get(k), Some(Ty::Map(_))) {
            continue;
        }
        let mut tail = std::collections::HashSet::new();
        tail_self_calls(&func.body, f, func.params.len(), &mut tail);
        if !tail.is_empty() {
            continue;
        }
        let mut marks = Vec::new();
        if handover_marks(func.params[k], &func.body, &mut marks) && !marks.is_empty() {
            g.own_param[i] = Some(k);
            g.own_marks.entry(f).or_default().extend(marks);
        }
    }
}

/// Whether `e` reads local `v` anywhere.
fn reads_var(e: &Expr, v: VarId) -> bool {
    matches!(e.kind, K::Read(Place::Local(x)) if x == v)
        || children(e).into_iter().any(|c| reads_var(c, v))
}

/// Where `body` may hand its parameter `v` to `map_set` although it also
/// reads it: the body is `map_set(v, k, x)`, or an `if` whose condition
/// only reads `v` and whose branches are such bodies, `v` itself, or do
/// not use `v`, where `k` and `x` only read `v` (`only_reads`), so every
/// read runs before the map is written and none after. Pushes the ids of
/// the handed-over reads; false for another shape.
fn handover_marks(v: VarId, body: &Expr, marks: &mut Vec<usize>) -> bool {
    if !reads_var(body, v) {
        return true;
    }
    match &body.kind {
        K::Read(Place::Local(x)) => *x == v,
        K::Builtin(Builtin::MapSet, args)
            if args.len() == 3 && matches!(args[0].kind, K::Read(Place::Local(x)) if x == v) =>
        {
            if !args[1..].iter().all(|a| only_reads(a, v)) {
                return false;
            }
            marks.push(args[0].id);
            true
        }
        K::If {
            cond, then, els, ..
        } => {
            only_reads(cond, v)
                && handover_marks(v, then, marks)
                && els.as_ref().is_none_or(|b| handover_marks(v, b, marks))
        }
        K::Block(items) if !items.is_empty() => {
            let (last, rest) = items.split_last().unwrap();
            rest.iter().all(|x| !reads_var(x, v)) && handover_marks(v, last, marks)
        }
        _ => false,
    }
}

/// Whether every read of local `v` in `e` keeps nothing of its map: a
/// key's value (`map_get`, `map_get_or`, `.k`, `[k]`), `map_has_key`, or
/// its length.
fn only_reads(e: &Expr, v: VarId) -> bool {
    let is_v = |x: &Expr| matches!(x.kind, K::Read(Place::Local(y)) if y == v);
    match &e.kind {
        K::Read(Place::Local(x)) => *x != v,
        K::Builtin(
            Builtin::MapGet | Builtin::MapGetOr | Builtin::MapHas | Builtin::MapLen | Builtin::Len,
            args,
        ) if args.first().is_some_and(is_v) => args[1..].iter().all(|a| only_reads(a, v)),
        K::Field(o, _) if is_v(o) => true,
        K::Index(o, i) if is_v(o) => only_reads(i, v),
        K::Lambda(..) => !reads_var(e, v),
        _ => children(e).into_iter().all(|c| only_reads(c, v)),
    }
}

/// The line an expression starts at. Its own `line` is where an error in
/// it is placed, which for one with statements inside (a loop, an `if`) is
/// the last of them.
fn first_line(e: &Expr) -> u32 {
    children(e)
        .into_iter()
        .map(first_line)
        .filter(|&l| l > 0)
        .fold(e.line, |first, l| if first == 0 { l } else { first.min(l) })
}

/// The line of the expression a function's result is.
fn last_line(body: &Expr) -> u32 {
    match &body.kind {
        K::Block(items) => items.last().map_or(body.line, last_line),
        _ => first_line(body),
    }
}

fn children(e: &Expr) -> Vec<&Expr> {
    match &e.kind {
        K::Int(_)
        | K::Float(_)
        | K::Bool(_)
        | K::Str(_)
        | K::Unit
        | K::Read(_)
        | K::Break
        | K::Continue => vec![],
        K::Store(_, v) | K::Check(v, ..) | K::Neg(v) | K::Not(v) => vec![v],
        K::ListSet { index, value, .. } => vec![index, value],
        K::Block(items) | K::Call(_, items) | K::Builtin(_, items) | K::List(items) => {
            items.iter().collect()
        }
        K::If {
            cond, then, els, ..
        } => {
            let mut v = vec![&**cond, &**then];
            if let Some(x) = els {
                v.push(x);
            }
            v
        }
        K::While(c, b) => vec![c, b],
        K::Loop(b) => vec![b],
        K::ForRange {
            start, end, body, ..
        }
        | K::MapRange {
            start, end, body, ..
        } => vec![start, end, body],
        K::ForList { list, body, .. } => vec![list, body],
        K::Return(v) => v.iter().map(|b| &**b).collect(),
        K::Bin(_, a, b) | K::And(a, b) | K::Or(a, b) | K::Index(a, b) => vec![a, b],
        K::Template(parts) => parts
            .iter()
            .filter_map(|p| match p {
                TPart::Val(v) => Some(v),
                TPart::Lit(_) => None,
            })
            .collect(),
        K::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
        K::Rec(fields) => fields.iter().map(|(_, v)| v).collect(),
        K::Spread { parts, .. } => parts.iter().collect(),
        K::Field(o, _) => vec![o],
        K::Coalesce(a, b) => vec![a, b],
        K::ForMap { map, body, .. } => vec![map, body],
        K::Tuple(items) | K::Variant(_, _, items) | K::Lambda(_, items) => items.iter().collect(),
        K::CallValue(f, args) => std::iter::once(&**f).chain(args.iter()).collect(),
        K::Ok(v) | K::Err(v) | K::Try(v) => vec![v],
        K::Struct(_, vals) => vals.iter().map(|(_, v)| v).collect(),
        K::Match { value, arms, .. } => {
            let mut v = vec![&**value];
            for a in arms {
                v.extend(a.guard.iter());
                v.push(&a.body);
            }
            v
        }
    }
}

/// The locals a pattern binds.
fn pat_vars(p: &Pat, out: &mut Vec<VarId>) {
    match p {
        Pat::Bind(v) => out.push(*v),
        Pat::List { items, rest } => {
            if let Some(Some(v)) = rest {
                out.push(*v);
            }
            for q in items {
                pat_vars(q, out);
            }
        }
        Pat::Tuple(ps) | Pat::Variant(_, _, ps) | Pat::Or(ps) => {
            for q in ps {
                pat_vars(q, out);
            }
        }
        Pat::Ok(q) | Pat::Err(q) => pat_vars(q, out),
        Pat::Fields(fs) => {
            for (_, q) in fs {
                pat_vars(q, out);
            }
        }
        _ => {}
    }
}

/// How each local is used in `e`: (used in a way that rules out keeping
/// its list in locals, used at all).
fn scan(e: &Expr, uses: &mut HashMap<VarId, (bool, bool)>) {
    let mut mark = |v: VarId, bad: bool| {
        let u = uses.entry(v).or_insert((false, false));
        u.0 |= bad;
        u.1 = true;
    };
    match &e.kind {
        K::Index(o, i) if matches!(o.kind, K::Read(Place::Local(_))) => {
            if let K::Read(Place::Local(v)) = o.kind {
                mark(v, false);
            }
            scan(i, uses);
        }
        K::Builtin(Builtin::Len, args)
            if args.len() == 1 && matches!(args[0].kind, K::Read(Place::Local(_))) =>
        {
            if let K::Read(Place::Local(v)) = args[0].kind {
                mark(v, false);
            }
        }
        K::ListSet {
            place: Place::Local(v),
            index,
            value,
            ..
        } => {
            mark(*v, false);
            scan(index, uses);
            scan(value, uses);
        }
        K::Read(Place::Local(v)) => mark(*v, true),
        K::Store(Place::Local(v), x) => {
            mark(*v, true);
            scan(x, uses);
        }
        K::ForRange { var, .. } | K::ForList { var, .. } | K::MapRange { var, .. } => {
            mark(*var, true);
            for c in children(e) {
                scan(c, uses);
            }
        }
        K::ForMap { key, val, .. } => {
            for v in [key, val].into_iter().flatten() {
                mark(*v, true);
            }
            for c in children(e) {
                scan(c, uses);
            }
        }
        K::Match { var, arms, .. } => {
            let mut bound = vec![*var];
            for a in arms {
                pat_vars(&a.pat, &mut bound);
            }
            for v in bound {
                mark(v, true);
            }
            for c in children(e) {
                scan(c, uses);
            }
        }
        _ => {
            for c in children(e) {
                scan(c, uses);
            }
        }
    }
}

/// Whether `body` assigns a place `e` reads.
fn stores_read(body: &Expr, e: &Expr) -> bool {
    fn stores(e: &Expr, read: &[Place]) -> bool {
        matches!(&e.kind, K::Store(p, _) if read.contains(p))
            || children(e).into_iter().any(|c| stores(c, read))
    }
    let mut read = Vec::new();
    places_read(e, &mut read);
    !read.is_empty() && stores(body, &read)
}

/// The places `e` reads, a list written in place included.
fn places_read(e: &Expr, out: &mut Vec<Place>) {
    match &e.kind {
        K::Read(p) | K::ListSet { place: p, .. } => out.push(*p),
        _ => {}
    }
    for c in children(e) {
        places_read(c, out);
    }
}

/// Whether the program puts the literal 0 or 1 in a list anywhere, so
/// `infer_bits` may make `Bit` elements.
pub fn may_make_bits(p: &Program) -> bool {
    fn bit(e: &Expr) -> bool {
        match &e.kind {
            K::Int(0 | 1) => true,
            K::Block(items) if items.len() == 1 => bit(&items[0]),
            _ => false,
        }
    }
    fn walk(e: &Expr) -> bool {
        let here = match &e.kind {
            K::List(items) => items.iter().any(bit),
            K::MapRange { body, .. } => bit(body),
            K::ListSet { value, .. } => bit(value),
            _ => false,
        };
        here || children(e).into_iter().any(walk)
    }
    walk(&p.main.body) || p.funcs.iter().any(|f| walk(&f.body))
}

/// Whether the kind holds a `Bit` anywhere.
fn has_bit(t: &Ty) -> bool {
    match t {
        Ty::Bit => true,
        Ty::List(e) | Ty::Map(e) | Ty::Opt(e) => has_bit(e),
        Ty::Rec(fs) | Ty::Struct(_, fs) => fs.iter().any(|(_, t)| has_bit(t)),
        Ty::Sum(ss) => ss.iter().flatten().any(|(_, t)| has_bit(t)),
        Ty::Tuple(ts) | Ty::Dyn(ts) | Ty::Fun(_, ts) => ts.iter().any(has_bit),
        Ty::Res(a, b) => has_bit(a) || has_bit(b),
        Ty::Enum(_, vs) => vs.iter().flat_map(|(_, ts)| ts).any(has_bit),
        _ => false,
    }
}

/// Whether the C generator handles every list of `Bit`s `infer_bits`
/// made: each is a plain `List<Bit>` (never inside another kind), made
/// by a list literal, `map(a..b, ..)`, `+`, a call or a read, and used
/// only by indexing, `for`, `len`, element writes, `+` with another, and
/// stores, arguments and results of the same kind. Anything else (a
/// builtin over it, a conversion to `List<Int>`) and the program is
/// inferred again without `Bit`s.
pub fn bits_supported(p: &Program, t: &Typed) -> bool {
    let mut reach = BTreeSet::new();
    let mut stack = vec![MAIN];
    while let Some(i) = stack.pop() {
        if reach.insert(i) {
            stack.extend(t.insts[i].calls.values().copied());
        }
    }
    let kind_ok = |k: &Ty| is_bytes(k) || !has_bit(k);
    if !t.globals.iter().all(kind_ok) {
        return false;
    }
    let place_ty = |inst: &Inst, pl: Place| match pl {
        Place::Local(v) => inst.vars[v].clone(),
        Place::Global(g) => t.globals[g].clone(),
    };
    let use_ok = |inst: &Inst, parent: &Expr, c: &Expr| -> bool {
        let same = |x: &Expr| std::ptr::eq(x, c);
        let parent_bytes = is_bytes(&inst.exprs[parent.id]);
        match &parent.kind {
            K::Store(pl, _) => is_bytes(&place_ty(inst, *pl)),
            K::Index(o, _) => same(o),
            K::ForList { list, .. } => same(list),
            K::Builtin(Builtin::Len, _) => true,
            K::Call(_, args) => match inst.calls.get(&parent.id) {
                Some(&target) => args
                    .iter()
                    .position(same)
                    .is_some_and(|k| t.insts[target].args.get(k).is_some_and(is_bytes)),
                None => true,
            },
            K::Return(_) => is_bytes(&inst.ret),
            K::Block(items) => !items.last().is_some_and(same) || parent_bytes,
            K::If { cond, valued, .. } => !same(cond) && (parent_bytes || !valued),
            K::Bin(Op::Add, a, b) => {
                parent_bytes
                    && [a, b].iter().all(|x| {
                        is_bytes(&inst.exprs[x.id])
                            || inst.exprs[x.id] == Ty::List(Box::new(Ty::Bot))
                    })
            }
            _ => false,
        }
    };
    fn walk(e: &Expr, inst: &Inst, use_ok: &dyn Fn(&Inst, &Expr, &Expr) -> bool) -> bool {
        if is_bytes(&inst.exprs[e.id])
            && !matches!(
                e.kind,
                K::Read(_)
                    | K::List(_)
                    | K::MapRange { .. }
                    | K::Bin(Op::Add, ..)
                    | K::Call(..)
                    | K::Block(_)
                    | K::If { .. }
            )
        {
            return false;
        }
        children(e)
            .into_iter()
            .all(|c| (!is_bytes(&inst.exprs[c.id]) || use_ok(inst, e, c)) && walk(c, inst, use_ok))
    }
    reach.iter().all(|&i| {
        let inst = &t.insts[i];
        let func = match inst.func {
            None => &p.main,
            Some(f) => &p.funcs[f],
        };
        inst.vars
            .iter()
            .chain(&inst.args)
            .chain(&inst.exprs)
            .chain([&inst.ret])
            .all(kind_ok)
            && (inst.func.is_none() || !is_bytes(&inst.exprs[func.body.id]) || is_bytes(&inst.ret))
            && walk(&func.body, inst, &use_ok)
    })
}

/// Whether `e` stores to any variable or list.
fn assigns(e: &Expr) -> bool {
    matches!(e.kind, K::Store(..) | K::ListSet { .. }) || children(e).into_iter().any(assigns)
}

/// The first parameter of instance `i` (of function `f`), when a variant
/// owning it may write that record in place: the parameter is a record,
/// and the body uses it only to read scalar fields (read from copies taken
/// on entry) and as the first part of one `{ ...p, k: v }` of the same
/// fields that runs at most once (outside any loop). That update then
/// writes the record itself when nothing else holds it. Not for a
/// function that calls itself in tail position (it restarts with
/// borrowed arguments).
fn reusable_first(func: &Func, f: FnId, inst: &Inst, i: usize) -> Option<VarId> {
    let &p = func.params.first()?;
    let Ty::Rec(fs) = inst.args.first()? else {
        return None;
    };
    let mut tails = std::collections::HashSet::new();
    tail_self_calls(&func.body, f, func.params.len(), &mut tails);
    if tails.iter().any(|id| inst.calls.get(id) == Some(&i)) {
        return None;
    }
    fn walk(
        e: &Expr,
        p: VarId,
        fs: &[(String, Ty)],
        inst: &Inst,
        in_loop: bool,
        updates: &mut usize,
    ) -> bool {
        let is_p = |x: &Expr| matches!(x.kind, K::Read(Place::Local(v)) if v == p);
        match &e.kind {
            K::Read(Place::Local(v)) => *v != p,
            K::Store(Place::Local(v), _)
            | K::ListSet {
                place: Place::Local(v),
                ..
            } if *v == p => false,
            K::Field(o, name) if is_p(o) => field_index(fs, name)
                .is_some_and(|k| matches!(fs[k].1, Ty::Int | Ty::Float | Ty::Bool)),
            K::Spread { map: false, parts } if parts.first().is_some_and(is_p) => {
                *updates += 1;
                !in_loop
                    && inst.exprs[e.id] == Ty::Rec(fs.to_vec())
                    && parts[1..].iter().all(|x| matches!(x.kind, K::Rec(_)))
                    && parts[1..]
                        .iter()
                        .all(|x| walk(x, p, fs, inst, in_loop, updates))
            }
            K::While(..)
            | K::Loop(_)
            | K::ForRange { .. }
            | K::ForList { .. }
            | K::MapRange { .. }
            | K::ForMap { .. } => children(e)
                .into_iter()
                .all(|c| walk(c, p, fs, inst, true, updates)),
            _ => children(e)
                .into_iter()
                .all(|c| walk(c, p, fs, inst, in_loop, updates)),
        }
    }
    let mut updates = 0;
    (walk(&func.body, p, fs, inst, false, &mut updates) && updates == 1).then_some(p)
}

/// The lowest and highest value an Int can have, held wider than Int so
/// that `+ - *` of two ranges cannot overflow.
type Range = (i128, i128);
const FULL: Range = (i64::MIN as i128, i64::MAX as i128);

fn fits_i64(r: Range) -> bool {
    r.0 >= FULL.0 && r.1 <= FULL.1
}

fn clamp_i64(r: Range) -> Range {
    (r.0.max(FULL.0), r.1.min(FULL.1))
}

/// The range of `a op b` for every pair of values in the two ranges.
fn range_op(op: Op, a: Range, b: Range) -> Range {
    match op {
        Op::Add => (a.0 + b.0, a.1 + b.1),
        Op::Sub => (a.0 - b.1, a.1 - b.0),
        Op::Mul => {
            let c = [a.0 * b.0, a.0 * b.1, a.1 * b.0, a.1 * b.1];
            (*c.iter().min().unwrap(), *c.iter().max().unwrap())
        }
        _ => FULL,
    }
}

fn constant_of(r: Range) -> Option<i128> {
    (r.0 == r.1).then_some(r.0)
}

/// The values `a` for which `a * k` fits in an Int (k not 0).
fn mul_range(k: i128) -> Range {
    let floor_div = |a: i128, b: i128| {
        let q = a / b;
        if a % b != 0 && ((a < 0) != (b < 0)) {
            q - 1
        } else {
            q
        }
    };
    let ceil_div = |a: i128, b: i128| -floor_div(-a, b);
    let (min, max) = FULL;
    // Dividing by a negative k turns each bound around.
    let (low_bound, high_bound) = if k > 0 { (min, max) } else { (max, min) };
    (ceil_div(low_bound, k), floor_div(high_bound, k))
}

fn i64_lit(v: i128) -> String {
    if v == i64::MIN as i128 {
        "INT64_MIN".to_string()
    } else {
        format!("INT64_C({v})")
    }
}

/// An index by a counted loop's variable `var`, by the list it goes into:
/// `xs[var]` (read or written), `rows[j][var]`, `rows[var][j]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Shape {
    Flat(VarId),
    Row(VarId, VarId),
    Col(VarId, VarId),
}

/// Whether `e` may stop a loop around it before its last iteration (an
/// error aside).
fn leaves_early(e: &Expr) -> bool {
    matches!(e.kind, K::Break | K::Return(_) | K::Try(_))
        || children(e).into_iter().any(leaves_early)
}

fn shapes_indexed(e: &Expr, var: VarId, out: &mut Vec<Shape>) {
    let local = |e: &Expr| match e.kind {
        K::Read(Place::Local(v)) => Some(v),
        _ => None,
    };
    match &e.kind {
        K::Index(o, i) => match (local(i), local(o), &o.kind) {
            (Some(v), Some(l), _) if v == var => out.push(Shape::Flat(l)),
            (Some(v), None, K::Index(rows, inner)) => match (local(rows), local(inner)) {
                (Some(r), Some(j)) if v == var && j != var => out.push(Shape::Row(r, j)),
                (Some(r), Some(k)) if k == var && v != var => out.push(Shape::Col(r, v)),
                _ => {}
            },
            _ => {}
        },
        K::ListSet {
            place: Place::Local(l),
            index,
            ..
        } if local(index) == Some(var) => out.push(Shape::Flat(*l)),
        _ => {}
    }
    for c in children(e) {
        shapes_indexed(c, var, out);
    }
}

fn writes(e: &Expr, out: &mut HashMap<VarId, ()>) {
    if let K::ListSet {
        place: Place::Local(v),
        ..
    } = e.kind
    {
        out.insert(v, ());
    }
    for c in children(e) {
        writes(c, out);
    }
}
