//! Static types for the whole program.
//!
//! The JIT infers each register's kind from the argument kinds it sees at
//! run time and joins them to a fixpoint across a call group. Ahead of
//! time there is no run to watch, so the same join runs from the program's
//! entry: the top level's literals give its bindings their kinds, each call
//! with known argument kinds makes (or reuses) an instance of its function
//! specialized to them, and a callee's return kind flows back to its
//! callers. Kinds only grow, so this converges; recursion starts from
//! `Bot` (no value yet) and settles in a pass or two.
//!
//! One kind per variable: a variable that holds an Int at one point and a
//! Float at another (legal olang) is refused for now, with the line. The
//! boxed fallback that will take such code comes later. The one mix kept
//! is a kind or `()` (`Opt`): what a map read gives, since a key may be
//! absent. Using such a value where `()` cannot go raises olang's type
//! error at run time, as the interpreter does.

use std::collections::HashMap;
use std::fmt;

use olang::kinds::{self, Kinds};

use crate::CompileError;
use crate::ir::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Ty {
    /// No value yet (or never: the type of `return`, `break`, `continue`).
    #[default]
    Bot,
    Unit,
    Int,
    /// An Int that is 0 or 1, only ever as a List's element kind: such a
    /// list keeps a byte per element (a sieve's flags). Made only when
    /// `infer_bits` asks, from the literals 0 and 1 put in a list; read
    /// out, it is an Int; joined with Int, it is Int.
    Bit,
    Float,
    Bool,
    Str,
    List(Box<Ty>),
    /// A map: String keys (an Int or Bool key is its text), one kind of
    /// value.
    Map(Box<Ty>),
    /// An anonymous record: its fields, in the order olang keeps them.
    Rec(Vec<(String, Ty)>),
    /// A value of the kind, or `()`. Never holds Unit or another Opt.
    Opt(Box<Ty>),
    /// A record of one of these shapes (each a `Rec`'s fields, no two
    /// with the same names in the same order): what records of different
    /// shapes give where they meet, such as a list of draw ops. Each
    /// record carries its shape's number, so a field is read through it.
    Sum(Vec<Vec<(String, Ty)>>),
    /// A tuple of these kinds.
    Tuple(Vec<Ty>),
    /// A Result: the kind inside `Ok`, the kind inside `Err` (`Bot` for a
    /// side never made).
    Res(Box<Ty>, Box<Ty>),
    /// A declared struct: its name and its fields' kinds, in declaration
    /// order.
    Struct(String, Vec<(String, Ty)>),
    /// A declared enum: its name and each variant's name and payload
    /// kinds (`Bot` where that variant is never made).
    Enum(String, Vec<(String, Vec<Ty>)>),
    /// A function value: which function (a lambda or a named function)
    /// and the kinds of the values it captured.
    Fun(FnId, Vec<Ty>),
    /// A value of one of these kinds, known only when the program runs:
    /// what a variable, a result or a branch holding values of different
    /// kinds gives. At most one kind of each class (`dyn_class`), in class
    /// order. In C, a one-slot record whose shape is the class.
    Dyn(Vec<Ty>),
}

/// The most shapes a `Sum` holds; past it the code stays boxed.
pub const SUM_LIMIT: usize = 8;

/// The class of a kind a `Dyn` can hold, which is its number in C (the
/// record's shape), or None for a kind it cannot hold. A `Dyn` holds one
/// kind per class: two lists of different element kinds are one `List`
/// whose element kinds join, or no `Dyn` at all.
pub fn dyn_class(t: &Ty) -> Option<i32> {
    Some(match t {
        Ty::Unit => 0,
        Ty::Int => 1,
        Ty::Float => 2,
        Ty::Bool => 3,
        Ty::Str => 4,
        Ty::List(_) => 5,
        Ty::Map(_) => 6,
        Ty::Rec(_) | Ty::Sum(_) => 7,
        Ty::Tuple(_) => 8,
        Ty::Res(..) => 9,
        Ty::Struct(..) => 10,
        Ty::Enum(..) => 11,
        Ty::Fun(..) => 12,
        _ => return None,
    })
}

/// The number a `Dyn` member is known by in C (the box's shape): its
/// class for a scalar or String, and for any other kind the class with
/// bits of a hash of the kind above it, so two kinds of one class (a
/// List<Int> and a List<String>) stay apart. The same everywhere in a
/// program, so a box passes between kinds of several unchanged.
pub fn dyn_tag(t: &Ty) -> Option<i32> {
    let c = dyn_class(t)?;
    if c <= 4 {
        return Some(c);
    }
    let mut h: u32 = 0x811c_9dc5;
    for b in format!("{t:?}").bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    Some(c | (((h & 0x03ff_ffff) as i32) << 5))
}

/// The kinds a value of kind `t` may be at run time, as `Dyn` members.
fn dyn_members(t: &Ty) -> Option<Vec<Ty>> {
    match t {
        Ty::Bot => Some(Vec::new()),
        Ty::Dyn(ms) => Some(ms.clone()),
        Ty::Opt(x) => {
            let mut ms = dyn_members(x)?;
            ms.push(Ty::Unit);
            Some(ms)
        }
        t => {
            dyn_class(t)?;
            Some(vec![t.clone()])
        }
    }
}

/// The kind holding a value of either kind: their join when one kind
/// holds both, else a `Dyn` of both. Only where a value is stored whole
/// (a variable, a result, a branch, a list item): a `Dyn` inside a
/// container is a different layout from the kind it replaces, so `join`
/// itself never makes one.
pub fn join_top(a: &Ty, b: &Ty) -> Option<Ty> {
    if let Some(j) = join(a, b) {
        return Some(j);
    }
    let mut ms = dyn_members(a)?;
    ms.extend(dyn_members(b)?);
    dyn_of(ms)
}

/// A `Dyn` of the members `ms` (one per class, joined), or the one kind
/// when they all are of one class.
fn dyn_of(ms: Vec<Ty>) -> Option<Ty> {
    let mut out: Vec<Ty> = Vec::new();
    for m in ms {
        let c = dyn_class(&m)?;
        // joined with a kind of its class that holds both, else kept
        // beside it (a List<Int> and a List<String>)
        let joined = out.iter_mut().find_map(|o| {
            if dyn_class(o) != Some(c) {
                return None;
            }
            let j = join(o, &m)?;
            (dyn_class(&j) == Some(c)).then_some((o, j))
        });
        match joined {
            Some((o, j)) => *o = j,
            None => out.push(m),
        }
    }
    out.sort_by_key(|m| (dyn_class(m), dyn_tag(m)));
    // two kinds whose numbers meet cannot be told apart
    for (k, a) in out.iter().enumerate() {
        if out[k + 1..].iter().any(|b| dyn_tag(b) == dyn_tag(a)) {
            return None;
        }
    }
    match out.len() {
        0 => Some(Ty::Bot),
        1 => out.pop(),
        _ => Some(Ty::Dyn(out)),
    }
}

impl Ty {
    pub fn is_heap(&self) -> bool {
        match self {
            Ty::Str
            | Ty::List(_)
            | Ty::Map(_)
            | Ty::Rec(_)
            | Ty::Sum(_)
            | Ty::Tuple(_)
            | Ty::Res(..)
            | Ty::Struct(..)
            | Ty::Enum(..)
            | Ty::Fun(..)
            | Ty::Dyn(_) => true,
            Ty::Opt(t) => t.is_heap(),
            _ => false,
        }
    }
    /// The kind of a value that may be `()`.
    pub fn opt(t: Ty) -> Ty {
        match t {
            Ty::Unit | Ty::Opt(_) => t,
            Ty::Dyn(mut ms) => {
                if !ms.contains(&Ty::Unit) {
                    ms.insert(0, Ty::Unit);
                }
                Ty::Dyn(ms)
            }
            t => Ty::Opt(Box::new(t)),
        }
    }
    /// Whether a container can hold this kind in one of its slots: an
    /// `Opt` of a scalar needs a flag beside the value, so it cannot.
    fn slot_ok(&self) -> bool {
        match self {
            Ty::Opt(t) => t.is_heap() || **t == Ty::Bot,
            _ => true,
        }
    }
    /// A container holding a kind its slots cannot, if any.
    fn bad_slot(&self) -> Option<&Ty> {
        match self {
            Ty::List(e) | Ty::Map(e) => {
                if !e.slot_ok() {
                    return Some(e);
                }
                e.bad_slot()
            }
            Ty::Rec(fs) => fs
                .iter()
                .find_map(|(_, t)| if !t.slot_ok() { Some(t) } else { t.bad_slot() }),
            Ty::Opt(t) => t.bad_slot(),
            Ty::Dyn(ms) => ms.iter().find_map(|t| t.bad_slot()),
            Ty::Sum(ss) => ss
                .iter()
                .flatten()
                .find_map(|(_, t)| if !t.slot_ok() { Some(t) } else { t.bad_slot() }),
            Ty::Struct(_, fs) => fs
                .iter()
                .find_map(|(_, t)| if !t.slot_ok() { Some(t) } else { t.bad_slot() }),
            _ => self
                .parts()
                .into_iter()
                .find_map(|t| if !t.slot_ok() { Some(t) } else { t.bad_slot() }),
        }
    }
    /// The kinds a tuple, Result or enum holds in its slots.
    pub fn parts(&self) -> Vec<&Ty> {
        match self {
            Ty::Tuple(ts) => ts.iter().collect(),
            Ty::Res(a, b) => vec![a, b],
            Ty::Struct(_, fs) => fs.iter().map(|(_, t)| t).collect(),
            Ty::Enum(_, vs) => vs.iter().flat_map(|(_, ts)| ts).collect(),
            Ty::Fun(_, ts) => ts.iter().collect(),
            _ => Vec::new(),
        }
    }
    /// What print, `to_string` and a template can write.
    fn printable(&self) -> bool {
        match self {
            Ty::Int | Ty::Bit | Ty::Float | Ty::Bool | Ty::Str | Ty::Unit | Ty::Bot => true,
            Ty::List(e) | Ty::Map(e) | Ty::Opt(e) => e.printable(),
            Ty::Rec(fs) => fs.iter().all(|(_, t)| t.printable()),
            Ty::Sum(ss) => ss.iter().flatten().all(|(_, t)| t.printable()),
            Ty::Tuple(_) | Ty::Res(..) | Ty::Struct(..) | Ty::Enum(..) => {
                self.parts().iter().all(|t| t.printable())
            }
            Ty::Fun(..) => false,
            Ty::Dyn(ms) => ms.iter().all(|t| t.printable()),
        }
    }
    /// The name olang's errors give the kind.
    /// The name olang's errors give a value of this kind: a struct's or
    /// enum's own name, else `kind_name`.
    pub fn type_name(&self) -> String {
        match self {
            Ty::Struct(n, _) | Ty::Enum(n, _) => n.clone(),
            t => t.kind_name().to_string(),
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Ty::Int | Ty::Bit => "Int",
            Ty::Float => "Float",
            Ty::Bool => "Bool",
            Ty::Str => "String",
            Ty::List(_) => "List",
            Ty::Map(_) => "Map",
            Ty::Rec(_) | Ty::Sum(_) => "Object",
            Ty::Tuple(_) => "Tuple",
            Ty::Res(..) => "Result",
            Ty::Struct(..) => "Struct",
            Ty::Enum(..) => "Enum",
            Ty::Fun(..) => "Function",
            Ty::Unit | Ty::Bot | Ty::Opt(_) => "Unit",
            // Known only at run time; code that names it asks the value.
            Ty::Dyn(_) => "Unit",
        }
    }
    /// The kind under a possible `()`.
    pub fn base(&self) -> &Ty {
        match self {
            Ty::Opt(t) => t,
            t => t,
        }
    }
    pub fn numeric(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }
    fn scalar_or_str(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float | Ty::Bool | Ty::Str)
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Bot => write!(f, "nothing"),
            Ty::Unit => write!(f, "()"),
            Ty::Int | Ty::Bit => write!(f, "Int"),
            Ty::Float => write!(f, "Float"),
            Ty::Bool => write!(f, "Bool"),
            Ty::Str => write!(f, "String"),
            Ty::List(t) if **t == Ty::Bot => write!(f, "List"),
            Ty::List(t) => write!(f, "List<{t}>"),
            Ty::Map(t) if **t == Ty::Bot => write!(f, "Map"),
            Ty::Map(t) => write!(f, "Map<String, {t}>"),
            Ty::Rec(fs) => {
                if fs.is_empty() {
                    return write!(f, "{{}}");
                }
                write!(f, "{{ ")?;
                for (i, (n, t)) in fs.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{n}: {t}")?;
                }
                write!(f, " }}")
            }
            Ty::Opt(t) => write!(f, "{t} or ()"),
            Ty::Sum(ss) => {
                for (i, fs) in ss.iter().enumerate() {
                    if i > 0 {
                        write!(f, " | ")?;
                    }
                    write!(f, "{}", Ty::Rec(fs.clone()))?;
                }
                Ok(())
            }
            Ty::Tuple(ts) => {
                write!(f, "(")?;
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{t}")?;
                }
                write!(f, ")")
            }
            Ty::Res(a, b) => write!(f, "Result<{a}, {b}>"),
            Ty::Struct(n, _) | Ty::Enum(n, _) => write!(f, "{n}"),
            Ty::Fun(..) => write!(f, "a function"),
            Ty::Dyn(ms) => {
                for (i, t) in ms.iter().enumerate() {
                    if i > 0 {
                        write!(f, " | ")?;
                    }
                    write!(f, "{t}")?;
                }
                Ok(())
            }
        }
    }
}

/// The join of two kinds, or None when no single kind holds both.
pub fn join(a: &Ty, b: &Ty) -> Option<Ty> {
    match (a, b) {
        (Ty::Bot, t) | (t, Ty::Bot) => Some(t.clone()),
        (Ty::Bit, Ty::Int) | (Ty::Int, Ty::Bit) => Some(Ty::Int),
        (Ty::Opt(x), Ty::Opt(y)) => Some(Ty::opt(join(x, y)?)),
        (Ty::Opt(x), Ty::Unit) | (Ty::Unit, Ty::Opt(x)) => Some(Ty::Opt(x.clone())),
        (Ty::Opt(x), y) | (y, Ty::Opt(x)) => Some(Ty::opt(join(x, y)?)),
        // Two values of several kinds: the same layout, so they join; a
        // value of one kind only where it is stored whole (`join_top`).
        // Inside a container they must keep their kinds, so a box made
        // for either stays right for the join.
        (Ty::Dyn(x), Ty::Dyn(y)) => {
            let j = dyn_of(x.iter().chain(y).cloned().collect())?;
            let Ty::Dyn(ms) = &j else { return None };
            x.iter().chain(y).all(|m| ms.contains(m)).then_some(j)
        }
        (Ty::Dyn(_), _) | (_, Ty::Dyn(_)) => None,
        (Ty::Unit, Ty::Unit) => Some(Ty::Unit),
        (Ty::Unit, y) | (y, Ty::Unit) => Some(Ty::opt(y.clone())),
        (Ty::List(x), Ty::List(y)) => Some(Ty::List(Box::new(join(x, y)?))),
        (Ty::Map(x), Ty::Map(y)) => Some(Ty::Map(Box::new(join(x, y)?))),
        (Ty::Rec(x), Ty::Rec(y)) => {
            if !same_names(x, y) {
                return join_shapes(std::slice::from_ref(x), std::slice::from_ref(y));
            }
            Some(Ty::Rec(join_fields(x, y)?))
        }
        (Ty::Sum(x), Ty::Sum(y)) => join_shapes(x, y),
        (Ty::Sum(x), Ty::Rec(y)) | (Ty::Rec(y), Ty::Sum(x)) => {
            join_shapes(x, std::slice::from_ref(y))
        }
        (Ty::Tuple(x), Ty::Tuple(y)) if x.len() == y.len() => Some(Ty::Tuple(
            x.iter()
                .zip(y)
                .map(|(a, b)| join(a, b))
                .collect::<Option<_>>()?,
        )),
        (Ty::Res(a, b), Ty::Res(c, d)) => {
            Some(Ty::Res(Box::new(join(a, c)?), Box::new(join(b, d)?)))
        }
        // One function: two lambdas, even alike, are two kinds for now.
        (Ty::Fun(f, x), Ty::Fun(g, y)) if f == g => Some(Ty::Fun(
            *f,
            x.iter()
                .zip(y)
                .map(|(a, b)| join(a, b))
                .collect::<Option<_>>()?,
        )),
        (Ty::Struct(n, x), Ty::Struct(m, y)) if n == m => {
            Some(Ty::Struct(n.clone(), join_fields(x, y)?))
        }
        (Ty::Enum(n, x), Ty::Enum(m, y)) if n == m => Some(Ty::Enum(
            n.clone(),
            x.iter()
                .zip(y)
                .map(|((v, a), (_, b))| {
                    Some((
                        v.clone(),
                        a.iter()
                            .zip(b)
                            .map(|(s, t)| join(s, t))
                            .collect::<Option<_>>()?,
                    ))
                })
                .collect::<Option<_>>()?,
        )),
        (x, y) if x == y => Some(x.clone()),
        _ => None,
    }
}

fn same_names(x: &[(String, Ty)], y: &[(String, Ty)]) -> bool {
    x.len() == y.len() && x.iter().zip(y).all(|((m, _), (n, _))| m == n)
}

fn join_fields(x: &[(String, Ty)], y: &[(String, Ty)]) -> Option<Vec<(String, Ty)>> {
    x.iter()
        .zip(y)
        .map(|((n, s), (_, t))| Some((n.clone(), join(s, t)?)))
        .collect()
}

/// Two lists of shapes as one: a shape in both (by its names) joins its
/// fields' kinds; one record has one shape, so only names tell them apart.
fn join_shapes(x: &[Vec<(String, Ty)>], y: &[Vec<(String, Ty)>]) -> Option<Ty> {
    let mut out: Vec<Vec<(String, Ty)>> = x.to_vec();
    for fs in y {
        match out.iter_mut().find(|g| same_names(g, fs)) {
            Some(g) => *g = join_fields(g, fs)?,
            None => out.push(fs.clone()),
        }
    }
    if out.len() > SUM_LIMIT {
        return None;
    }
    Some(if out.len() == 1 {
        Ty::Rec(out.pop().unwrap())
    } else {
        Ty::Sum(out)
    })
}

/// A scalar or String: inside a record, two that differ in kind are
/// simply unequal.
fn plain(t: &Ty) -> bool {
    matches!(t, Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Unit)
}

/// Whether `==` between the two kinds is compiled: equal kinds (lists,
/// maps and records of one element kind), numbers, and anything against
/// a kind it can never equal, which is `false`.
pub fn eq_ok(x: &Ty, y: &Ty) -> bool {
    match (x, y) {
        // Functions have no equality: olang raises.
        (Ty::Fun(..), _) | (_, Ty::Fun(..)) => false,
        (Ty::Bot, _) | (_, Ty::Bot) => true,
        // Each kind the value may be, against the other side.
        (Ty::Dyn(ms), y) => ms.iter().all(|m| eq_ok(m, y)),
        (x, Ty::Dyn(ms)) => ms.iter().all(|m| eq_ok(x, m)),
        (Ty::Opt(a), Ty::Opt(b)) => eq_ok(a, b),
        (Ty::Opt(a), b) | (b, Ty::Opt(a)) => *b == Ty::Unit || eq_ok(a, b),
        (Ty::List(a), Ty::List(b)) => strict_eq_ok(a, b),
        (Ty::Map(a), Ty::Map(b)) => **a == Ty::Bot || **b == Ty::Bot || (a == b && eq_ok(a, b)),
        (Ty::Rec(a), Ty::Rec(b)) => {
            let same_keys =
                a.len() == b.len() && a.iter().all(|(n, _)| b.iter().any(|(m, _)| m == n));
            !same_keys
                || a.iter().all(|(n, t)| {
                    let u = &b.iter().find(|(m, _)| m == n).unwrap().1;
                    (t == u || *t == Ty::Bot || *u == Ty::Bot || (plain(t) && plain(u)))
                        && eq_ok(t, u)
                })
        }
        // Comparing records of several shapes is not compiled yet; against
        // any other kind they are never equal.
        (Ty::Sum(_), Ty::Sum(_) | Ty::Rec(_) | Ty::Map(_))
        | (Ty::Rec(_) | Ty::Map(_), Ty::Sum(_)) => false,
        // A map and a record with the same entries are equal in olang.
        (Ty::Map(_), Ty::Rec(_)) | (Ty::Rec(_), Ty::Map(_)) => false,
        (Ty::Tuple(a), Ty::Tuple(b)) => {
            a.len() != b.len() || a.iter().zip(b).all(|(t, u)| part_eq_ok(t, u))
        }
        (Ty::Res(a, b), Ty::Res(c, d)) => part_eq_ok(a, c) && part_eq_ok(b, d),
        (Ty::Struct(n, a), Ty::Struct(m, b)) => {
            n != m || a.iter().zip(b).all(|((_, t), (_, u))| part_eq_ok(t, u))
        }
        (Ty::Enum(n, a), Ty::Enum(m, b)) => {
            n != m
                || a.iter()
                    .zip(b)
                    .all(|((_, x), (_, y))| x.iter().zip(y).all(|(t, u)| part_eq_ok(t, u)))
        }
        // A tuple against a list, or a struct against a record or map:
        // not compiled yet.
        (Ty::Tuple(_), Ty::List(_)) | (Ty::List(_), Ty::Tuple(_)) => false,
        (Ty::Struct(..), Ty::Rec(_) | Ty::Map(_) | Ty::Sum(_))
        | (Ty::Rec(_) | Ty::Map(_) | Ty::Sum(_), Ty::Struct(..)) => false,
        // Other kinds that differ are never equal: `false`.
        _ => true,
    }
}

/// A kind as olang's kind sets see it. The JIT infers with these sets,
/// and olang's rules for what an operator or a numeric builtin makes of
/// them (`olang::kinds`) decide the result kinds here too, so the two
/// inferences cannot disagree about them.
fn kinds_of(t: &Ty) -> Kinds {
    match t {
        Ty::Bot => Kinds::NONE,
        Ty::Unit => Kinds::UNIT,
        Ty::Int | Ty::Bit => Kinds::INT,
        Ty::Float => Kinds::FLOAT,
        Ty::Bool => Kinds::BOOL,
        Ty::Str => Kinds::STR,
        Ty::List(_) => Kinds::LIST,
        Ty::Map(_) => Kinds::MAP,
        Ty::Rec(_) | Ty::Sum(_) | Ty::Struct(..) => Kinds::STRUCT,
        Ty::Tuple(_) => Kinds::TUPLE,
        Ty::Res(..) => Kinds::RESULT,
        // a variant or a function has no kind set of its own; no operator
        // rule takes one
        Ty::Enum(..) | Ty::Fun(..) => Kinds::NONE,
        Ty::Opt(t) => kinds_of(t) | Kinds::UNIT,
        // known only when the program runs: any of its kinds
        Ty::Dyn(ms) => ms.iter().fold(Kinds::NONE, |k, m| k | kinds_of(m)),
    }
}

/// The scalar kind a single-kind set names, if it is one.
fn scalar_of(k: Kinds) -> Option<Ty> {
    match k {
        Kinds::INT => Some(Ty::Int),
        Kinds::FLOAT => Some(Ty::Float),
        Kinds::BOOL => Some(Ty::Bool),
        Kinds::STR => Some(Ty::Str),
        _ => None,
    }
}

/// The result kind olang's rules give a numeric builtin on these scalar
/// argument kinds.
fn numeric_call(name: &str, ts: &[Ty]) -> Option<Ty> {
    let args: Vec<Kinds> = ts.iter().map(kinds_of).collect();
    scalar_of(kinds::call(name, &args)?)
}

/// Whether two parts of structures compare: of one kind, one never made,
/// or two scalars (of different kinds, never equal inside a structure).
/// Whether `==` of items of kinds `a` and `b` inside two lists is
/// compiled: olang compares them strictly there (of one kind, then equal
/// as it; 1 and 1.0 differ), so items of different classes are unequal.
pub fn strict_eq_ok(a: &Ty, b: &Ty) -> bool {
    if *a == Ty::Bot || *b == Ty::Bot {
        return true;
    }
    if a == b {
        return eq_ok(a, b);
    }
    if matches!(a, Ty::Opt(_)) || matches!(b, Ty::Opt(_)) {
        return false;
    }
    let (Some(xs), Some(ys)) = (dyn_members(a), dyn_members(b)) else {
        return false;
    };
    xs.iter().all(|m| {
        ys.iter().all(|n| {
            let (c, d) = (dyn_class(m), dyn_class(n));
            if c != d {
                // a map and a record may be equal in olang
                return !matches!(c, Some(6 | 7)) && !matches!(d, Some(6 | 7));
            }
            if m == n {
                return eq_ok(m, n);
            }
            match (m, n) {
                (Ty::List(p), Ty::List(q)) => strict_eq_ok(p, q),
                _ => false,
            }
        })
    })
}

fn part_eq_ok(t: &Ty, u: &Ty) -> bool {
    (t == u || *t == Ty::Bot || *u == Ty::Bot || (plain(t) && plain(u))) && eq_ok(t, u)
}

/// One case of an operation on a `Dyn`: Some(Some(kind)) when olang
/// computes it, Some(None) when olang raises its type error
/// (`ol_fail_binop`), None when it is not compiled.
pub fn dyn_pair(op: Op, a: &Ty, b: &Ty) -> Option<Option<Ty>> {
    use Op::*;
    let scalar = |t: &Ty| matches!(t, Ty::Unit | Ty::Int | Ty::Float | Ty::Bool | Ty::Str);
    if !scalar(a) || !scalar(b) {
        // Containers: lists add when their items are of one kind; a
        // tuple's arithmetic and comparing lists are not compiled; any
        // other pair is olang's type error.
        return match (a, b) {
            (Ty::Tuple(_), _) | (_, Ty::Tuple(_)) => None,
            (Ty::List(x), Ty::List(y)) => match op {
                Add if x == y || **x == Ty::Bot || **y == Ty::Bot => {
                    Some(Some(if **x == Ty::Bot { b.clone() } else { a.clone() }))
                }
                Add => Some(Some(Ty::List(Box::new(join_top(x, y)?)))),
                Lt | Le | Gt | Ge => None,
                _ => Some(None),
            },
            (
                Ty::Unit
                | Ty::Int
                | Ty::Float
                | Ty::Bool
                | Ty::Str
                | Ty::List(_)
                | Ty::Map(_)
                | Ty::Rec(_)
                | Ty::Res(..)
                | Ty::Struct(..)
                | Ty::Enum(..)
                | Ty::Fun(..),
                Ty::Unit
                | Ty::Int
                | Ty::Float
                | Ty::Bool
                | Ty::Str
                | Ty::List(_)
                | Ty::Map(_)
                | Ty::Rec(_)
                | Ty::Res(..)
                | Ty::Struct(..)
                | Ty::Enum(..)
                | Ty::Fun(..),
            ) if op != Eq && op != Ne => Some(None),
            _ => None,
        };
    }
    Some(match op {
        Add | Sub | Mul | Div | Mod => match (a, b) {
            (Ty::Int, Ty::Int) => Some(Ty::Int),
            (p, q) if p.numeric() && q.numeric() => Some(Ty::Float),
            (Ty::Str, Ty::Str) if op == Add => Some(Ty::Str),
            _ => None,
        },
        Lt | Le | Gt | Ge => match (a, b) {
            (p, q) if p.numeric() && q.numeric() => Some(Ty::Bool),
            (Ty::Str, Ty::Str) => Some(Ty::Bool),
            _ => None,
        },
        Eq | Ne => Some(Ty::Bool),
    })
}

pub const MAIN: usize = 0;

#[derive(Debug, Default)]
pub struct Inst {
    /// None for the top level.
    pub func: Option<FnId>,
    pub args: Vec<Ty>,
    pub vars: Vec<Ty>,
    pub exprs: Vec<Ty>,
    pub ret: Ty,
    /// The instance each call expression (by id) calls.
    pub calls: HashMap<usize, usize>,
    /// Operations (by expression id) on a value of several kinds, done
    /// for each kind it turns out to be.
    pub splits: HashMap<usize, Split>,
}

/// An operation on a value of several kinds (its operand, by expression
/// id): what it does for each kind the value may be, in class order.
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    pub operand: usize,
    pub cases: Vec<(Ty, Case)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Case {
    /// Compiled as for a value of that kind, giving this kind.
    Kind(Ty),
    /// `()`, as olang gives for this kind (`().a`, `{a: 1}[0]`).
    Unit,
    /// olang's type error for this kind.
    Fail(String),
}

#[derive(Debug)]
pub struct Typed {
    pub insts: Vec<Inst>,
    pub globals: Vec<Ty>,
}

pub fn infer(p: &Program) -> Result<Typed, CompileError> {
    infer_with(p, false)
}

/// `infer`, with lists the literals 0 and 1 fill made of `Bit`s. The
/// caller checks the result is one the C generator takes
/// (`cgen::bits_supported`), else infers again without.
pub fn infer_bits(p: &Program) -> Result<Typed, CompileError> {
    infer_with(p, true)
}

fn infer_with(p: &Program, bits: bool) -> Result<Typed, CompileError> {
    let mut cx = Cx {
        bits,
        p,
        insts: vec![Inst {
            func: None,
            vars: vec![Ty::Bot; p.main.vars.len()],
            exprs: vec![Ty::Bot; p.main.n_exprs],
            ..Default::default()
        }],
        by_key: HashMap::new(),
        globals: vec![Ty::Bot; p.globals.len()],
        changed: false,
    };
    let mut rounds = 0;
    loop {
        cx.changed = false;
        // A refusal counts only once kinds have settled: a kind still
        // growing (a list of records that gains a shape on a later pass)
        // may make it go away.
        // Only an instance still called counts: one made for argument
        // kinds that later grew is left behind.
        let mut refused = Vec::new();
        let mut i = 0;
        while i < cx.insts.len() {
            if let Err(e) = cx.run(i) {
                refused.push((i, e));
            }
            i += 1;
        }
        if !cx.changed {
            if !refused.is_empty() {
                let live = cx.live();
                if let Some((_, e)) = refused.into_iter().find(|(i, _)| live[*i]) {
                    return Err(e);
                }
            }
            break;
        }
        rounds += 1;
        if rounds > 500 {
            return Err(CompileError::at(0, "type inference did not settle"));
        }
    }
    // Declared return kinds hold.
    for inst in &cx.insts {
        if let Some(f) = inst.func {
            let func = &p.funcs[f];
            if let Some(d) = &func.ret_decl
                && !fits(d, &inst.ret)
            {
                return Err(CompileError::at(
                    func.line,
                    format!(
                        "`{}` is declared to return {:?} but returns {}",
                        func.name, d, inst.ret
                    ),
                ));
            }
        }
    }
    Ok(Typed {
        insts: cx.insts,
        globals: cx.globals,
    })
}

pub fn fits(d: &Decl, t: &Ty) -> bool {
    match (d, t) {
        (_, Ty::Bot) => true,
        (Decl::Int, Ty::Int)
        | (Decl::Float, Ty::Float)
        | (Decl::Bool, Ty::Bool)
        | (Decl::Str, Ty::Str) => true,
        (Decl::Unit, Ty::Unit) => true,
        (Decl::List, Ty::List(_)) => true,
        (Decl::Map, Ty::Map(_) | Ty::Rec(_) | Ty::Sum(_)) => true,
        (Decl::Named(d), Ty::Struct(n, _) | Ty::Enum(n, _)) => d == n,
        // Some of its kinds fit: the others raise olang's error at run time.
        (d, Ty::Dyn(ms)) => ms.iter().any(|m| fits(d, m)),
        _ => false,
    }
}

impl Cx<'_> {
    /// The instances the top level reaches through calls.
    fn live(&self) -> Vec<bool> {
        let mut live = vec![false; self.insts.len()];
        let mut todo = vec![MAIN];
        while let Some(i) = todo.pop() {
            if std::mem::replace(&mut live[i], true) {
                continue;
            }
            todo.extend(self.insts[i].calls.values().copied());
        }
        live
    }

    /// The kind a list holds for an element `e` of kind `t`.
    fn bit_elem(&self, e: &Expr, t: Ty) -> Ty {
        if self.bits && t == Ty::Int && bit_literal(e) {
            Ty::Bit
        } else {
            t
        }
    }
}

struct Cx<'a> {
    p: &'a Program,
    insts: Vec<Inst>,
    by_key: HashMap<(FnId, Vec<Ty>), usize>,
    globals: Vec<Ty>,
    changed: bool,
    /// Whether the literals 0 and 1 put in a list make `Bit` elements.
    bits: bool,
}

/// The literal 0 or 1.
fn bit_literal(e: &Expr) -> bool {
    match &e.kind {
        K::Int(0 | 1) => true,
        K::Block(items) if items.len() == 1 => bit_literal(&items[0]),
        _ => false,
    }
}

/// An element read out of a list: a `Bit` is an Int.
fn read_out(t: Ty) -> Ty {
    if t == Ty::Bit { Ty::Int } else { t }
}

struct Frame<'f> {
    func: &'f Func,
    inst: Inst,
    me: usize,
    /// Operands (by expression id) already inferred, taken as this kind
    /// while an operation on them is inferred.
    subst: HashMap<usize, Ty>,
}

impl<'a> Cx<'a> {
    fn run(&mut self, i: usize) -> Result<(), CompileError> {
        let p = self.p;
        let func = match self.insts[i].func {
            None => &p.main,
            Some(f) => &p.funcs[f],
        };
        let inst = std::mem::take(&mut self.insts[i]);
        let mut fr = Frame {
            func,
            inst,
            me: i,
            subst: HashMap::new(),
        };
        let r = self.expr(&mut fr, &func.body);
        match r {
            Ok(t) => {
                if fr.inst.func.is_some() {
                    self.ret(&mut fr, &t, func.body.line)?;
                }
                self.insts[i] = fr.inst;
                Ok(())
            }
            Err(e) => {
                self.insts[i] = fr.inst;
                Err(e)
            }
        }
    }

    fn ret(&mut self, fr: &mut Frame, t: &Ty, line: u32) -> Result<(), CompileError> {
        let Some(j) = join_top(&fr.inst.ret, t) else {
            return Err(CompileError::at(
                line,
                format!(
                    "`{}` returns {} here and {} elsewhere; one kind per function result for now",
                    fr.func.name, t, fr.inst.ret
                ),
            ));
        };
        if j != fr.inst.ret {
            fr.inst.ret = j;
            self.changed = true;
        }
        Ok(())
    }

    fn place_ty(&self, fr: &Frame, p: Place) -> Ty {
        match p {
            Place::Local(v) => fr.inst.vars[v].clone(),
            Place::Global(g) => self.globals[g].clone(),
        }
    }

    fn store(&mut self, fr: &mut Frame, p: Place, t: &Ty, line: u32) -> Result<(), CompileError> {
        self.store_as(fr, p, t, line, join_top)
    }

    /// A store whose value the place's own layout must take as it is (an
    /// element written into a list in place): no `Dyn` made.
    fn store_in_place(
        &mut self,
        fr: &mut Frame,
        p: Place,
        t: &Ty,
        line: u32,
    ) -> Result<(), CompileError> {
        self.store_as(fr, p, t, line, join)
    }

    fn store_as(
        &mut self,
        fr: &mut Frame,
        p: Place,
        t: &Ty,
        line: u32,
        how: fn(&Ty, &Ty) -> Option<Ty>,
    ) -> Result<(), CompileError> {
        let (slot, name) = match p {
            Place::Local(v) => (&mut fr.inst.vars[v], &fr.func.vars[v]),
            Place::Global(g) => (&mut self.globals[g], &self.p.globals[g]),
        };
        let Some(j) = how(slot, t) else {
            return Err(CompileError::at(
                line,
                format!(
                    "`{name}` holds {t} here and {} elsewhere; the native compiler needs one kind per variable for now",
                    slot
                ),
            ));
        };
        if j != *slot {
            *slot = j;
            self.changed = true;
        }
        Ok(())
    }

    fn set(&mut self, fr: &mut Frame, e: &Expr, t: Ty) -> Ty {
        if fr.inst.exprs[e.id] != t {
            fr.inst.exprs[e.id] = t.clone();
            self.changed = true;
        }
        t
    }

    fn instance(&mut self, f: FnId, args: Vec<Ty>, line: u32) -> Result<usize, CompileError> {
        if let Some(&i) = self.by_key.get(&(f, args.clone())) {
            return Ok(i);
        }
        let func = &self.p.funcs[f];
        for (k, (d, t)) in func.param_decls.iter().zip(&args).enumerate() {
            if let Some(d) = d
                && !fits(d, t)
            {
                return Err(CompileError::at(
                    line,
                    format!(
                        "`{}`'s parameter `{}` is declared {:?}, but this call passes {}",
                        func.name, func.vars[func.params[k]], d, t
                    ),
                ));
            }
        }
        let mut vars = vec![Ty::Bot; func.vars.len()];
        for (&v, t) in func.params.iter().zip(&args) {
            vars[v] = t.clone();
        }
        let i = self.insts.len();
        self.insts.push(Inst {
            func: Some(f),
            args: args.clone(),
            vars,
            exprs: vec![Ty::Bot; func.n_exprs],
            ret: Ty::Bot,
            calls: HashMap::new(),
            splits: HashMap::new(),
        });
        self.by_key.insert((f, args), i);
        self.changed = true;
        Ok(i)
    }

    fn expr(&mut self, fr: &mut Frame, e: &Expr) -> Result<Ty, CompileError> {
        if let Some(t) = fr.subst.get(&e.id) {
            return Ok(t.clone());
        }
        // An operation whose operand may be of several kinds: inferred for
        // each kind it may be.
        if let Some(op) = split_operand(e) {
            let ot = self.expr(fr, op)?;
            if let Ty::Dyn(ms) = &ot {
                let t = self.split(fr, e, op, ms.clone())?;
                return Ok(self.set(fr, e, t));
            }
            fr.subst.insert(op.id, ot);
            let t = self.expr_kind(fr, e);
            fr.subst.remove(&op.id);
            fr.inst.splits.remove(&e.id);
            let t = t?;
            return Ok(self.set(fr, e, t));
        }
        let t = self.expr_kind(fr, e)?;
        Ok(self.set(fr, e, t))
    }

    /// `e`, an operation on `op` whose value is one of the kinds `ms`:
    /// inferred for each; a kind olang rejects raises its error there.
    fn split(
        &mut self,
        fr: &mut Frame,
        e: &Expr,
        op: &Expr,
        ms: Vec<Ty>,
    ) -> Result<Ty, CompileError> {
        let mut cases = Vec::new();
        let mut out: Option<Ty> = None;
        let mut first_err = None;
        for m in ms {
            fr.subst.insert(op.id, m.clone());
            let r = self.expr_kind(fr, e);
            fr.subst.remove(&op.id);
            let case = match r {
                Ok(t) => Case::Kind(t),
                Err(err) => match olang_case(e, &m, &fr.inst) {
                    Some(c) => c,
                    None => return Err(err),
                },
            };
            let t = match &case {
                Case::Kind(t) => Some(t.clone()),
                Case::Unit => Some(Ty::Unit),
                Case::Fail(msg) => {
                    first_err.get_or_insert_with(|| msg.clone());
                    None
                }
            };
            if let Some(t) = t {
                out = Some(match out {
                    None => t,
                    Some(o) => join_top(&o, &t).ok_or_else(|| {
                        CompileError::at(
                            e.line,
                            format!("this operation gives {o} or {t}; not compiled natively yet"),
                        )
                    })?,
                });
            }
            cases.push((m, case));
        }
        let Some(out) = out else {
            return Err(CompileError::at(
                e.line,
                format!(
                    "this operation always fails ({}); left to olang",
                    first_err.unwrap_or_default()
                ),
            ));
        };
        fr.inst.splits.insert(
            e.id,
            Split {
                operand: op.id,
                cases,
            },
        );
        Ok(out)
    }

    fn expr_kind(&mut self, fr: &mut Frame, e: &Expr) -> Result<Ty, CompileError> {
        let line = e.line;
        let bad = |msg: String| Err(CompileError::at(line, msg));
        let t = match &e.kind {
            K::Int(_) => Ty::Int,
            K::Float(_) => Ty::Float,
            K::Bool(_) => Ty::Bool,
            K::Str(_) => Ty::Str,
            K::Unit => Ty::Unit,
            K::Read(p) => self.place_ty(fr, *p),
            K::Store(p, v) => {
                let t = self.expr(fr, v)?;
                self.store(fr, *p, &t, line)?;
                Ty::Unit
            }
            K::Check(v, d, name) => {
                let t = self.expr(fr, v)?;
                match &t {
                    // Checked when it runs: the kinds that fit go on.
                    Ty::Dyn(ms) if !name.is_empty() && fits(d, &t) => {
                        dyn_of(ms.iter().filter(|m| fits(d, m)).cloned().collect())
                            .expect("a fitting member")
                    }
                    _ if !fits(d, &t) => {
                        return bad(format!("declared {:?}, but the value is {}", d, t));
                    }
                    _ => t,
                }
            }
            K::ListSet {
                place,
                index,
                value,
                ..
            } => {
                let it = self.expr(fr, index)?;
                let vt = self.expr(fr, value)?;
                if !matches!(it, Ty::Int | Ty::Bot) {
                    return bad(format!("a list index must be an Int, not {it}"));
                }
                match self.place_ty(fr, *place) {
                    Ty::List(_) | Ty::Bot => {}
                    other => {
                        return bad(format!(
                            "writing an element of {other} is not compiled natively yet"
                        ));
                    }
                }
                let vt = self.bit_elem(value, vt);
                self.store_in_place(fr, *place, &Ty::List(Box::new(vt)), line)?;
                Ty::Unit
            }
            K::Block(items) => {
                let mut t = Ty::Unit;
                for it in items {
                    t = self.expr(fr, it)?;
                }
                t
            }
            K::If {
                cond,
                then,
                els,
                valued,
            } => {
                let c = self.expr(fr, cond)?;
                if !matches!(c, Ty::Bool | Ty::Bot) && !may_be(&c, &Ty::Bool) {
                    return bad(format!("an `if` condition must be a Bool, not {c}"));
                }
                let a = self.expr(fr, then)?;
                let b = match els {
                    Some(x) => self.expr(fr, x)?,
                    None => Ty::Unit,
                };
                if *valued {
                    match join_top(&a, &b) {
                        Some(t) => t,
                        None => {
                            return bad(format!(
                                "the branches of this `if` give {a} and {b}; not compiled natively yet"
                            ));
                        }
                    }
                } else {
                    Ty::Unit
                }
            }
            K::While(c, body) => {
                let ct = self.expr(fr, c)?;
                if !matches!(ct, Ty::Bool | Ty::Bot) && !may_be(&ct, &Ty::Bool) {
                    return bad(format!("a `while` condition must be a Bool, not {ct}"));
                }
                self.expr(fr, body)?;
                Ty::Unit
            }
            K::Loop(body) => {
                self.expr(fr, body)?;
                Ty::Unit
            }
            K::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                for x in [start, end] {
                    let t = self.expr(fr, x)?;
                    if !matches!(t, Ty::Int | Ty::Bot) {
                        return bad(format!("a range bound must be an Int, not {t}"));
                    }
                }
                self.store(fr, Place::Local(*var), &Ty::Int, line)?;
                self.expr(fr, body)?;
                Ty::Unit
            }
            K::ForList { var, list, body } => {
                match self.expr(fr, list)? {
                    Ty::List(t) => self.store(fr, Place::Local(*var), &read_out(*t), line)?,
                    Ty::Opt(l) if matches!(*l, Ty::List(_)) => {
                        let Ty::List(t) = *l else { unreachable!() };
                        self.store(fr, Place::Local(*var), &read_out(*t), line)?
                    }
                    // by character
                    Ty::Str => self.store(fr, Place::Local(*var), &Ty::Str, line)?,
                    // a tuple of one kind, by item
                    Ty::Tuple(ts) if !ts.is_empty() && ts.iter().all(|t| *t == ts[0]) => {
                        self.store(fr, Place::Local(*var), &ts[0], line)?
                    }
                    Ty::Bot => {}
                    other => {
                        return bad(format!("`for` over {other} is not compiled natively yet"));
                    }
                }
                self.expr(fr, body)?;
                Ty::Unit
            }
            K::MapRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                for x in [start, end] {
                    let t = self.expr(fr, x)?;
                    if !matches!(t, Ty::Int | Ty::Bot) {
                        return bad(format!("a range bound must be an Int, not {t}"));
                    }
                }
                self.store(fr, Place::Local(*var), &Ty::Int, line)?;
                let t = self.expr(fr, body)?;
                Ty::List(Box::new(self.bit_elem(body, t)))
            }
            K::Break | K::Continue => Ty::Bot,
            K::Return(v) => {
                let t = match v {
                    Some(v) => self.expr(fr, v)?,
                    None => Ty::Unit,
                };
                self.ret(fr, &t, line)?;
                Ty::Bot
            }
            K::Bin(op, a, b) => {
                let x = self.expr(fr, a)?;
                let y = self.expr(fr, b)?;
                self.bin(*op, &x, &y, line)?
            }
            K::And(a, b) | K::Or(a, b) => {
                let mut ts = Vec::new();
                for s in [a, b] {
                    let t = self.expr(fr, s)?;
                    ts.push(t);
                }
                // A value of several kinds may be a Bool: the other side
                // may then be any kind, olang's error naming it.
                let dyn_bool = ts.iter().any(|t| may_be(t, &Ty::Bool));
                for t in &ts {
                    if !matches!(t, Ty::Bool | Ty::Bot)
                        && !may_be(t, &Ty::Bool)
                        && !(dyn_bool
                            && matches!(
                                t,
                                Ty::Int
                                    | Ty::Float
                                    | Ty::Str
                                    | Ty::Unit
                                    | Ty::List(_)
                                    | Ty::Map(_)
                                    | Ty::Rec(_)
                                    | Ty::Tuple(_)
                                    | Ty::Res(..)
                            ))
                    {
                        return bad(format!("`&&` and `||` take Bools, not {t}"));
                    }
                }
                Ty::Bool
            }
            K::Neg(a) => match self.expr(fr, a)? {
                t @ (Ty::Int | Ty::Float | Ty::Bot) => t,
                Ty::Opt(t) if matches!(*t, Ty::Int | Ty::Float | Ty::Bot) => *t,
                // Its numeric members negated, the others olang's error.
                Ty::Dyn(ms) if ms.iter().any(|m| matches!(m, Ty::Int | Ty::Float)) => dyn_of(
                    ms.into_iter()
                        .filter(|m| matches!(m, Ty::Int | Ty::Float))
                        .collect(),
                )
                .expect("numeric members"),
                t => return bad(format!("cannot negate {t}")),
            },
            K::Not(a) => match self.expr(fr, a)? {
                Ty::Bool | Ty::Bot => Ty::Bool,
                Ty::Opt(t) if matches!(*t, Ty::Bool | Ty::Bot) => Ty::Bool,
                t if may_be(&t, &Ty::Bool) => Ty::Bool,
                t => return bad(format!("`!` takes a Bool, not {t}")),
            },
            K::Call(f, args) => {
                let mut ts = Vec::with_capacity(args.len());
                for a in args {
                    ts.push(self.expr(fr, a)?);
                }
                if ts.contains(&Ty::Bot) {
                    Ty::Bot
                } else {
                    let i = self.instance(*f, ts, line)?;
                    if fr.inst.calls.get(&e.id) != Some(&i) {
                        fr.inst.calls.insert(e.id, i);
                        self.changed = true;
                    }
                    if i == fr.me {
                        fr.inst.ret.clone()
                    } else {
                        self.insts[i].ret.clone()
                    }
                }
            }
            K::Builtin(b, args) => {
                let mut ts = Vec::with_capacity(args.len());
                for a in args {
                    ts.push(self.expr(fr, a)?);
                }
                match b {
                    Builtin::MapList
                    | Builtin::Filter
                    | Builtin::Fold
                    | Builtin::Find
                    | Builtin::Any
                    | Builtin::All
                    | Builtin::ColSortBy => self.higher_order(fr, e, *b, &ts, line)?,
                    _ => self.builtin(*b, &ts, line)?,
                }
            }
            K::Index(o, i) => {
                let ot = self.expr(fr, o)?;
                let it = self.expr(fr, i)?;
                match ot {
                    Ty::List(t) => {
                        if !matches!(it, Ty::Int | Ty::Bot) {
                            return bad(format!("a list index must be an Int, not {it}"));
                        }
                        read_out(*t)
                    }
                    // A character.
                    Ty::Str if matches!(it, Ty::Int | Ty::Bot) => Ty::Str,
                    // A list that may be `()`: olang's type error when it is.
                    Ty::Opt(t) if matches!(*t, Ty::List(_)) => {
                        if !matches!(it, Ty::Int | Ty::Bot) {
                            return bad(format!("a list index must be an Int, not {it}"));
                        }
                        let Ty::List(e) = *t else { unreachable!() };
                        read_out(*e)
                    }
                    Ty::Map(_) | Ty::Opt(_) => {
                        key_ok(&it, line)?;
                        field_of(&ot, None, line)?
                    }
                    Ty::Rec(_) | Ty::Sum(_) => match &i.kind {
                        K::Str(name) => field_of(&ot, Some(name), line)?,
                        _ => {
                            return bad(
                                "reading a record's field by a computed key is not compiled natively yet"
                                    .into(),
                            );
                        }
                    },
                    Ty::Tuple(ts) => match &i.kind {
                        // Past the end: olang's error where it runs.
                        K::Int(n) => usize::try_from(*n)
                            .ok()
                            .and_then(|n| ts.get(n))
                            .cloned()
                            .unwrap_or(Ty::Bot),
                        _ if ts.iter().all(|t| *t == ts[0]) && matches!(it, Ty::Int | Ty::Bot) => {
                            ts[0].clone()
                        }
                        _ => {
                            return bad("a tuple of several kinds indexed by a computed index is not compiled natively yet".into());
                        }
                    },
                    Ty::Bot => Ty::Bot,
                    other => return bad(format!("indexing {other} is not compiled natively yet")),
                }
            }
            K::List(items) => {
                let mut t = Ty::Bot;
                for it in items {
                    let x = self.expr(fr, it)?;
                    let x = self.bit_elem(it, x);
                    t = match join_top(&t, &x) {
                        Some(j) => j,
                        None => {
                            return bad(format!(
                                "a list holding both {t} and {x} is not compiled natively yet"
                            ));
                        }
                    };
                }
                Ty::List(Box::new(t))
            }
            K::Template(parts) => {
                for p in parts {
                    if let TPart::Val(v) = p {
                        let t = self.expr(fr, v)?;
                        if !t.printable() {
                            return bad(format!("interpolating {t} is not compiled natively yet"));
                        }
                    }
                }
                Ty::Str
            }
            K::Map(entries) => {
                let mut t = Ty::Bot;
                for (k, v) in entries {
                    let kt = self.expr(fr, k)?;
                    key_ok(&kt, line)?;
                    let x = self.expr(fr, v)?;
                    t = match join_top(&t, &x) {
                        Some(j) => j,
                        None => {
                            return bad(format!(
                                "a map holding both {t} and {x} is not compiled natively yet"
                            ));
                        }
                    };
                }
                Ty::Map(Box::new(t))
            }
            K::Rec(fields) => {
                if fields.len() > 64 {
                    return bad(
                        "a record of more than 64 fields is not compiled natively yet".into(),
                    );
                }
                let mut out = Vec::with_capacity(fields.len());
                for (n, v) in fields {
                    let t = self.expr(fr, v)?;
                    out.push((n.clone(), t));
                }
                Ty::Rec(out)
            }
            K::Spread { map, parts } => {
                let mut ts = Vec::with_capacity(parts.len());
                for x in parts {
                    ts.push(self.expr(fr, x)?);
                }
                if ts.contains(&Ty::Bot) {
                    Ty::Bot
                } else if *map {
                    let mut t = Ty::Bot;
                    for x in &ts {
                        let Ty::Map(v) = x else {
                            return bad(format!(
                                "spreading {x} into a map is not compiled natively yet"
                            ));
                        };
                        t = match join(&t, v) {
                            Some(j) => j,
                            None => {
                                return bad(format!(
                                    "a map holding both {t} and {v} is not compiled natively yet"
                                ));
                            }
                        };
                    }
                    Ty::Map(Box::new(t))
                } else {
                    let mut out: Vec<(String, Ty)> = Vec::new();
                    for x in &ts {
                        let Ty::Rec(fs) = x else {
                            return bad(format!(
                                "spreading {x} into a record is not compiled natively yet"
                            ));
                        };
                        for (n, t) in fs {
                            match out.iter_mut().find(|(m, _)| m == n) {
                                Some(slot) => slot.1 = t.clone(),
                                None => out.push((n.clone(), t.clone())),
                            }
                        }
                    }
                    if out.len() > 64 {
                        return bad(
                            "a record of more than 64 fields is not compiled natively yet".into(),
                        );
                    }
                    Ty::Rec(out)
                }
            }
            K::Field(o, name) => {
                let ot = self.expr(fr, o)?;
                field_of(&ot, Some(name), line)?
            }
            K::Coalesce(a, b) => {
                let at = self.expr(fr, a)?;
                let bt = self.expr(fr, b)?;
                // `xs[i] ?? d`: the default also stands in for an item
                // outside the list.
                let object = match &a.kind {
                    K::Index(o, _) => fr.inst.exprs[o.id].clone(),
                    _ => Ty::Unit,
                };
                match (object.base(), &at) {
                    (Ty::List(_), Ty::Bot) => bt,
                    (Ty::List(_), Ty::Opt(v)) if !v.is_heap() => {
                        return bad(
                            "`??` on an item of a list of numbers and `()` is not compiled natively yet"
                                .into(),
                        );
                    }
                    (Ty::List(_), Ty::Opt(_) | Ty::Unit) => coalesce(&at, &bt, line)?,
                    (Ty::List(_), Ty::Dyn(ms)) if ms.contains(&Ty::Unit) => {
                        return bad(
                            "`??` on an item of several kinds is not compiled natively yet".into(),
                        );
                    }
                    (Ty::List(_), _) => coalesce(&Ty::Opt(Box::new(at)), &bt, line)?,
                    (Ty::Dyn(ms), _) if ms.iter().any(|m| matches!(m.base(), Ty::List(_))) => {
                        return bad(
                            "`??` on an index into a value of several kinds is not compiled natively yet"
                                .into(),
                        );
                    }
                    _ => coalesce(&at, &bt, line)?,
                }
            }
            K::ForMap {
                key,
                val,
                map,
                body,
            } => {
                match self.expr(fr, map)? {
                    Ty::Map(v) => {
                        if let Some(k) = key {
                            self.store(fr, Place::Local(*k), &Ty::Str, line)?;
                        }
                        if let Some(x) = val {
                            self.store(fr, Place::Local(*x), &v, line)?;
                        }
                    }
                    Ty::Bot => {}
                    other => {
                        return bad(format!("`entries` of {other} is not compiled natively yet"));
                    }
                }
                self.expr(fr, body)?;
                Ty::Unit
            }
            K::Lambda(f, caps) => {
                let mut ts = Vec::with_capacity(caps.len());
                for c in caps {
                    ts.push(self.expr(fr, c)?);
                }
                if ts.contains(&Ty::Bot) {
                    Ty::Bot
                } else {
                    Ty::Fun(*f, ts)
                }
            }
            K::CallValue(callee, args) => {
                let ft = self.expr(fr, callee)?;
                let mut ts = Vec::with_capacity(args.len());
                for a in args {
                    ts.push(self.expr(fr, a)?);
                }
                match ft {
                    Ty::Fun(f, caps) => self.call_value(fr, e, f, &caps, ts, line)?,
                    Ty::Bot => Ty::Bot,
                    other => return bad(format!("calling {other} is not compiled natively yet")),
                }
            }
            K::Tuple(items) => {
                let mut ts = Vec::with_capacity(items.len());
                for it in items {
                    ts.push(self.expr(fr, it)?);
                }
                Ty::Tuple(ts)
            }
            K::Ok(v) => Ty::Res(Box::new(self.expr(fr, v)?), Box::new(Ty::Bot)),
            K::Err(v) => Ty::Res(Box::new(Ty::Bot), Box::new(self.expr(fr, v)?)),
            K::Try(v) => match self.expr(fr, v)? {
                Ty::Res(ok, err) => {
                    if fr.inst.func.is_some() {
                        self.ret(fr, &Ty::Res(Box::new(Ty::Bot), err), line)?;
                    }
                    *ok
                }
                Ty::Bot => Ty::Bot,
                other => return bad(format!("`?` on {other} is not compiled natively yet")),
            },
            K::Struct(id, vals) => {
                let def = &self.p.structs[*id];
                let mut fields: Vec<(String, Ty)> = def
                    .fields
                    .iter()
                    .map(|(n, _)| (n.clone(), Ty::Bot))
                    .collect();
                for (slot, v) in vals {
                    let t = self.expr(fr, v)?;
                    if let Some(d) = &def.fields[*slot].1
                        && !fits(d, &t)
                    {
                        return bad(format!(
                            "the field `{}` of {} is declared {:?}, but the value is {t}",
                            def.fields[*slot].0, def.name, d
                        ));
                    }
                    fields[*slot].1 = t;
                }
                Ty::Struct(def.name.clone(), fields)
            }
            K::Variant(en, v, args) => {
                let def = &self.p.enums[*en];
                let mut payload = Vec::with_capacity(args.len());
                for (a, d) in args.iter().zip(&def.variants[*v].1) {
                    let t = self.expr(fr, a)?;
                    if let Some(d) = d
                        && !fits(d, &t)
                    {
                        return bad(format!(
                            "`{}` takes {:?}, but the value is {t}",
                            def.variants[*v].0, d
                        ));
                    }
                    payload.push(t);
                }
                let variants = def
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(i, (n, ds))| {
                        let ts = if i == *v {
                            payload.clone()
                        } else {
                            vec![Ty::Bot; ds.len()]
                        };
                        (n.clone(), ts)
                    })
                    .collect();
                Ty::Enum(def.name.clone(), variants)
            }
            K::Match {
                var,
                value,
                arms,
                valued,
            } => {
                let vt = self.expr(fr, value)?;
                self.store(fr, Place::Local(*var), &vt, line)?;
                let mut t = Ty::Bot;
                for arm in arms {
                    self.pat(fr, &arm.pat, &vt, line)?;
                    if let Some(g) = &arm.guard {
                        let gt = self.expr(fr, g)?;
                        if !matches!(gt, Ty::Bool | Ty::Bot) {
                            return bad(format!("a guard must be a Bool, not {gt}"));
                        }
                    }
                    let bt = self.expr(fr, &arm.body)?;
                    if *valued {
                        t = match join_top(&t, &bt) {
                            Some(j) => j,
                            None => {
                                return bad(format!(
                                    "the arms of this `match` give {t} and {bt}; not compiled natively yet"
                                ));
                            }
                        };
                    }
                }
                if *valued { t } else { Ty::Unit }
            }
        };
        if let Some(inner) = t.bad_slot() {
            return Err(CompileError::at(
                line,
                format!(
                    "a list, map or record holding {inner} is not compiled natively yet; give the value a default with `??`"
                ),
            ));
        }
        Ok(t)
    }

    /// Calling function `f` (its captures of kinds `caps`) with arguments
    /// of kinds `args`, at call expression `e`: the instance's result.
    fn call_value(
        &mut self,
        fr: &mut Frame,
        e: &Expr,
        f: FnId,
        caps: &[Ty],
        args: Vec<Ty>,
        line: u32,
    ) -> Result<Ty, CompileError> {
        let func = &self.p.funcs[f];
        if caps.len() + args.len() != func.params.len() {
            return Err(CompileError::at(
                line,
                format!(
                    "this function takes {} arguments, given {}; not compiled natively",
                    func.params.len() - caps.len(),
                    args.len()
                ),
            ));
        }
        if args.contains(&Ty::Bot) {
            return Ok(Ty::Bot);
        }
        let mut all = caps.to_vec();
        all.extend(args);
        let i = self.instance(f, all, line)?;
        Ok(self.record_call(fr, e, i))
    }

    /// Call expression `e` calls instance `i`: its result kind so far.
    fn record_call(&mut self, fr: &mut Frame, e: &Expr, i: usize) -> Ty {
        if fr.inst.calls.get(&e.id) != Some(&i) {
            fr.inst.calls.insert(e.id, i);
            self.changed = true;
        }
        if i == fr.me {
            fr.inst.ret.clone()
        } else {
            self.insts[i].ret.clone()
        }
    }

    /// `map(xs, f)`, `filter(xs, f)`, `fold(xs, init, f)` over a list,
    /// each calling `f`'s instance for the list's elements (recorded at
    /// `e`).
    fn higher_order(
        &mut self,
        fr: &mut Frame,
        e: &Expr,
        b: Builtin,
        ts: &[Ty],
        line: u32,
    ) -> Result<Ty, CompileError> {
        let name = builtin_name(b);
        let want = if b == Builtin::Fold { 3 } else { 2 };
        if matches!(
            b,
            Builtin::Find | Builtin::Any | Builtin::All | Builtin::ColSortBy
        ) {
            return self.with_function(fr, e, b, ts, line);
        }
        if ts.len() != want {
            return Err(CompileError::at(
                line,
                format!("{name} takes {want} arguments, given {}", ts.len()),
            ));
        }
        let (list, f) = (&ts[0], &ts[want - 1]);
        if *list == Ty::Bot || *f == Ty::Bot || (b == Builtin::Fold && ts[1] == Ty::Bot) {
            return Ok(Ty::Bot);
        }
        let refuse = || {
            Err(CompileError::at(
                line,
                format!(
                    "{name}({}) is not compiled natively yet",
                    ts.iter()
                        .map(|t| t.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ))
        };
        let (Ty::List(elem), Ty::Fun(fid, caps)) = (list, f) else {
            return refuse();
        };
        let elem = (**elem).clone();
        match b {
            Builtin::MapList | Builtin::Filter => {
                // An empty list's elements have no kind: `f` never runs.
                if elem == Ty::Bot {
                    return Ok(if b == Builtin::Filter {
                        list.clone()
                    } else {
                        Ty::List(Box::new(Ty::Bot))
                    });
                }
                let r = self.call_value(fr, e, *fid, caps, vec![elem.clone()], line)?;
                if b == Builtin::Filter {
                    if !matches!(r, Ty::Bool | Ty::Bot) {
                        return Err(CompileError::at(
                            line,
                            format!(
                                "filter with a function giving {r} is not compiled natively yet"
                            ),
                        ));
                    }
                    Ok(list.clone())
                } else {
                    Ok(Ty::List(Box::new(r)))
                }
            }
            _ => {
                let mut acc = ts[1].clone();
                if elem == Ty::Bot {
                    return Ok(acc);
                }
                // The accumulator's kind grows with what `f` gives back.
                // A new instance answers `Bot` until it has run, so this
                // settles over the rounds of `infer`. Only the instance for
                // the final accumulator is recorded as the call's: the
                // ones tried on the way stay unused.
                let func = &self.p.funcs[*fid];
                if caps.len() + 2 != func.params.len() {
                    return Err(CompileError::at(
                        line,
                        format!(
                            "fold's function takes {} arguments, not 2; not compiled natively",
                            func.params.len() - caps.len()
                        ),
                    ));
                }
                for round in 0.. {
                    if round == 8 {
                        return Err(CompileError::at(
                            line,
                            "this fold's accumulator kind did not settle; not compiled natively yet",
                        ));
                    }
                    let mut all = caps.clone();
                    all.push(acc.clone());
                    all.push(elem.clone());
                    let i = self.instance(*fid, all, line)?;
                    let r = if i == fr.me {
                        fr.inst.ret.clone()
                    } else {
                        self.insts[i].ret.clone()
                    };
                    let Some(j) = join(&acc, &r) else {
                        return Err(CompileError::at(
                            line,
                            format!(
                                "this fold's accumulator is {acc} and then {r}; not compiled natively yet"
                            ),
                        ));
                    };
                    if r == Ty::Bot || j == acc {
                        self.record_call(fr, e, i);
                        break;
                    }
                    acc = j;
                }
                Ok(acc)
            }
        }
    }

    /// `find`, `any`, `all` (a predicate giving a Bool) and `col.sort_by`
    /// (a key giving an Int, Float or String) over a list.
    fn with_function(
        &mut self,
        fr: &mut Frame,
        e: &Expr,
        b: Builtin,
        ts: &[Ty],
        line: u32,
    ) -> Result<Ty, CompileError> {
        let name = builtin_name(b);
        if ts.len() != 2 {
            return Err(CompileError::at(
                line,
                format!("{name} takes 2 arguments, given {}", ts.len()),
            ));
        }
        if ts.contains(&Ty::Bot) {
            return Ok(Ty::Bot);
        }
        let (Ty::List(elem), Ty::Fun(fid, caps)) = (&ts[0], &ts[1]) else {
            return Err(CompileError::at(
                line,
                format!("{name}({}, {}) is not compiled natively yet", ts[0], ts[1]),
            ));
        };
        let elem = (**elem).clone();
        let done = match b {
            Builtin::Find => Ty::opt(elem.clone()),
            Builtin::ColSortBy => ts[0].clone(),
            _ => Ty::Bool,
        };
        // An empty list's elements have no kind: the function never runs.
        if elem == Ty::Bot {
            return Ok(done);
        }
        let r = self.call_value(fr, e, *fid, caps, vec![elem], line)?;
        let fits = match b {
            Builtin::ColSortBy => matches!(r, Ty::Int | Ty::Float | Ty::Str | Ty::Bot),
            _ => matches!(r, Ty::Bool | Ty::Bot),
        };
        if !fits {
            return Err(CompileError::at(
                line,
                format!("{name} with a function giving {r} is not compiled natively yet"),
            ));
        }
        Ok(done)
    }

    /// The kinds a pattern binds, matched against a value of kind `t`. A
    /// pattern that can never match `t` binds nothing.
    fn pat(&mut self, fr: &mut Frame, p: &Pat, t: &Ty, line: u32) -> Result<(), CompileError> {
        if *t == Ty::Bot {
            return Ok(());
        }
        if let Pat::Bind(v) = p {
            return self.store(fr, Place::Local(*v), t, line);
        }
        // Against a value of several kinds: tried against each (a kind it
        // cannot match binds nothing), as olang matches strictly by kind.
        if let Ty::Dyn(ms) = t {
            if let Pat::Or(_) | Pat::Wild = p {
            } else {
                for m in ms.clone() {
                    self.pat(fr, p, &m, line)?;
                }
                return Ok(());
            }
        }
        let t = t.base().clone();
        match (p, &t) {
            (Pat::Tuple(ps), Ty::Tuple(ts)) if ps.len() == ts.len() => {
                for (p, t) in ps.iter().zip(ts) {
                    self.pat(fr, p, t, line)?;
                }
            }
            (Pat::Tuple(ps), Ty::List(e)) => {
                for p in ps {
                    self.pat(fr, p, e, line)?;
                }
            }
            (Pat::List { items, rest }, Ty::List(e)) => {
                for p in items {
                    self.pat(fr, p, e, line)?;
                }
                if let Some(Some(v)) = rest {
                    self.store(fr, Place::Local(*v), &t, line)?;
                }
            }
            (Pat::Ok(p), Ty::Res(a, _)) => self.pat(fr, p, a, line)?,
            (Pat::Err(p), Ty::Res(_, b)) => self.pat(fr, p, b, line)?,
            (Pat::Variant(en, v, ps), Ty::Enum(name, vs)) if *name == self.p.enums[*en].name => {
                if ps.len() == vs[*v].1.len() {
                    for (p, t) in ps.iter().zip(&vs[*v].1) {
                        self.pat(fr, p, t, line)?;
                    }
                }
            }
            (Pat::Fields(ps), Ty::Struct(_, fs) | Ty::Rec(fs)) => {
                for (n, p) in ps {
                    if let Some((_, t)) = fs.iter().find(|(m, _)| m == n) {
                        self.pat(fr, p, t, line)?;
                    }
                }
            }
            (Pat::Fields(_), Ty::Sum(_) | Ty::Map(_)) => {
                return Err(CompileError::at(
                    line,
                    format!("a record pattern against {t} is not compiled natively yet"),
                ));
            }
            (Pat::Or(ps), _) => {
                for p in ps {
                    self.pat(fr, p, &t, line)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn bin(&self, op: Op, x: &Ty, y: &Ty, line: u32) -> Result<Ty, CompileError> {
        use Op::*;
        // A value that may be `()` takes part as its kind; when it is `()`
        // the operation raises olang's type error (`==` simply answers).
        if !matches!(op, Eq | Ne) && (matches!(x, Ty::Opt(_)) || matches!(y, Ty::Opt(_))) {
            return self.bin(op, x.base(), y.base(), line);
        }
        if *x == Ty::Bot || *y == Ty::Bot {
            return Ok(match op {
                Eq | Ne | Lt | Le | Gt | Ge => Ty::Bool,
                _ => Ty::Bot,
            });
        }
        if !matches!(op, Eq | Ne) && (matches!(x, Ty::Dyn(_)) || matches!(y, Ty::Dyn(_))) {
            return self.dyn_bin(op, x, y, line);
        }
        let refuse = || {
            Err(CompileError::at(
                line,
                format!("{x} {} {y} is not compiled natively yet", op_symbol(op)),
            ))
        };
        Ok(match op {
            Add | Sub | Mul | Div | Mod => match (x, y) {
                // items of different kinds: a list of several (olang's
                // lists hold any)
                (Ty::List(a), Ty::List(b)) if op == Add => {
                    match join(a, b).or_else(|| join_top(a, b)) {
                        Some(t) => Ty::List(Box::new(t)),
                        None => return refuse(),
                    }
                }
                (a, b) if a.scalar_or_str() && b.scalar_or_str() => {
                    match scalar_of(kinds::binary(&op.ast(), kinds_of(a), kinds_of(b))) {
                        Some(t) => t,
                        None => return refuse(),
                    }
                }
                _ => return refuse(),
            },
            Eq | Ne => {
                if !eq_ok(x, y) {
                    return refuse();
                }
                Ty::Bool
            }
            Lt | Le | Gt | Ge => match (x, y) {
                (a, b) if a.numeric() && b.numeric() => Ty::Bool,
                (Ty::Str, Ty::Str) => Ty::Bool,
                _ => return refuse(),
            },
        })
    }

    /// An operation on a value of several kinds: each pair of kinds the
    /// operands may be is compiled as its own case. A pair olang rejects
    /// raises olang's type error where it runs; only scalars and Strings
    /// take part for now.
    fn dyn_bin(&self, op: Op, x: &Ty, y: &Ty, line: u32) -> Result<Ty, CompileError> {
        let xs = dyn_members(x).unwrap_or_default();
        let ys = dyn_members(y).unwrap_or_default();
        let mut out = Ty::Bot;
        for a in &xs {
            for b in &ys {
                let Some(r) = dyn_pair(op, a, b) else {
                    return Err(CompileError::at(
                        line,
                        format!("{x} {} {y} is not compiled natively yet", op_symbol(op)),
                    ));
                };
                if let Some(r) = r {
                    out = join_top(&out, &r).ok_or_else(|| {
                        CompileError::at(
                            line,
                            format!("{x} {} {y} is not compiled natively yet", op_symbol(op)),
                        )
                    })?;
                }
            }
        }
        Ok(out)
    }

    fn builtin(&self, b: Builtin, ts: &[Ty], line: u32) -> Result<Ty, CompileError> {
        use Builtin::*;
        let name = builtin_name(b);
        let refuse = || {
            let shown: Vec<String> = ts.iter().map(|t| t.to_string()).collect();
            Err(CompileError::at(
                line,
                format!("{name}({}) is not compiled natively yet", shown.join(", ")),
            ))
        };
        let arity = |n: usize| -> Result<(), CompileError> {
            if ts.len() != n {
                Err(CompileError::at(
                    line,
                    format!("{name} takes {n} argument(s), given {}", ts.len()),
                ))
            } else {
                Ok(())
            }
        };
        if ts.contains(&Ty::Bot) {
            // Settles on a later pass; the result kind is known for most.
            return Ok(match b {
                Println | Print => Ty::Unit,
                ToString | TypeOf => Ty::Str,
                ToInt | Len | Round | Floor | Ceil | Trunc | MonotonicMs | MapLen => Ty::Int,
                ToFloat | Sqrt | Sin | Cos | MathF(_) | MathAtan2 | MathLog => Ty::Float,
                MathSign | MathGcd | MathLcm | MathFactorial | MathIntOp(_) => Ty::Int,
                MapHas | IsOk | IsErr => Ty::Bool,
                MapKeys | StrLines => Ty::List(Box::new(Ty::Str)),
                StrPad(_) | StrFixed => Ty::Str,
                _ => Ty::Bot,
            });
        }
        // A map builtin given a record: not yet.
        if matches!(
            b,
            MapGet | MapGetOr | MapHas | MapSet | MapRemove | MapLen | MapKeys | MapValues
        ) && let Some(Ty::Rec(_) | Ty::Struct(..)) = ts.first()
        {
            return Err(CompileError::at(
                line,
                format!(
                    "{name} of a record is not compiled natively yet; read its fields with `.`"
                ),
            ));
        }
        Ok(match b {
            Println | Print => {
                // `println(a, b)` prints them with a space between;
                // `print` takes one value
                if b == Print && ts.len() > 1 {
                    return refuse();
                }
                if ts.iter().any(|t| !t.printable()) {
                    return refuse();
                }
                Ty::Unit
            }
            ToString => {
                arity(1)?;
                if !ts[0].printable() {
                    return refuse();
                }
                Ty::Str
            }
            ToInt => {
                arity(1)?;
                if !ts[0].numeric() {
                    return refuse();
                }
                return numeric_call("to_int", ts).map_or_else(refuse, Ok);
            }
            ToFloat => {
                arity(1)?;
                // A number that may be `()` (a field some shapes lack):
                // olang's type error when it is.
                if !ts[0].base().numeric() {
                    return refuse();
                }
                return numeric_call("to_float", &[ts[0].base().clone()]).map_or_else(refuse, Ok);
            }
            Len => {
                arity(1)?;
                if !matches!(ts[0].base(), Ty::List(_) | Ty::Str) && !matches!(ts[0], Ty::Tuple(_))
                {
                    return refuse();
                }
                Ty::Int
            }
            Abs => {
                arity(1)?;
                if !ts[0].numeric() {
                    return refuse();
                }
                return numeric_call("abs", ts).map_or_else(refuse, Ok);
            }
            Min | Max => {
                if ts.len() != 2 || ts[0] != ts[1] || !ts[0].numeric() {
                    return refuse();
                }
                ts[0].clone()
            }
            TypeOf => {
                arity(1)?;
                Ty::Str
            }
            Concat => {
                arity(2)?;
                if !matches!((&ts[0], &ts[1]), (Ty::List(_), Ty::List(_))) {
                    return refuse();
                }
                return self.bin(Op::Add, &ts[0], &ts[1], line);
            }
            Head | Tail => {
                arity(1)?;
                let Ty::List(e) = &ts[0] else { return refuse() };
                if b == Head {
                    (**e).clone()
                } else {
                    ts[0].clone()
                }
            }
            MapMerge => {
                arity(2)?;
                match (&ts[0], &ts[1]) {
                    (Ty::Map(a), Ty::Map(c)) if **a == Ty::Bot => Ty::Map(c.clone()),
                    (Ty::Map(a), Ty::Map(c)) if **c == Ty::Bot || a == c => Ty::Map(a.clone()),
                    _ => return refuse(),
                }
            }
            StrLastIndexOf => {
                arity(2)?;
                if ts[0] != Ty::Str || ts[1] != Ty::Str {
                    return refuse();
                }
                Ty::opt(Ty::Int)
            }
            // Of Ints, Bools or Strings: a Float's `==` and its hash differ
            // on 0.0 and -0.0.
            ColUnique => {
                arity(1)?;
                match &ts[0] {
                    Ty::List(e) if matches!(**e, Ty::Int | Ty::Bool | Ty::Str | Ty::Bot) => {
                        ts[0].clone()
                    }
                    _ => return refuse(),
                }
            }
            Clamp => {
                arity(3)?;
                // the combinations olang takes; any other raises, as boxed
                // code does
                match (&ts[0], &ts[1], &ts[2]) {
                    (Ty::Int, Ty::Int, Ty::Int) => Ty::Int,
                    (Ty::Float | Ty::Int, Ty::Float, Ty::Float) | (Ty::Float, Ty::Int, Ty::Int) => {
                        Ty::Float
                    }
                    _ => return refuse(),
                }
            }
            Unwrap => {
                arity(1)?;
                let Ty::Res(ok, _) = &ts[0] else {
                    return refuse();
                };
                (**ok).clone()
            }
            IsOk | IsErr => {
                arity(1)?;
                if !matches!(ts[0], Ty::Res(..)) {
                    return refuse();
                }
                Ty::Bool
            }
            AssertFail(k) => {
                let n = if k <= crate::ir::ASSERT_NE { 2 } else { 1 };
                if ts.len() != n && (ts.len() != n + 1 || ts[n] != Ty::Str) {
                    return refuse();
                }
                // what olang's assert_eq takes as equal: an Int and a
                // Float at the top, else values of one kind
                if k <= crate::ir::ASSERT_NE {
                    if !comparable(&ts[0], &ts[1], true) {
                        return refuse();
                    }
                } else if ts[0] != Ty::Bool {
                    return refuse();
                }
                Ty::Bot
            }
            StrPad(_) => {
                arity(3)?;
                if !matches!((&ts[0], &ts[1], &ts[2]), (Ty::Str, Ty::Int, Ty::Str)) {
                    return refuse();
                }
                Ty::Str
            }
            StrFixed => {
                arity(2)?;
                if !matches!((&ts[0], &ts[1]), (Ty::Int | Ty::Float, Ty::Int)) {
                    return refuse();
                }
                Ty::Str
            }
            StrLines => {
                arity(1)?;
                if ts[0] != Ty::Str {
                    return refuse();
                }
                Ty::List(Box::new(Ty::Str))
            }
            UnwrapOr => {
                arity(2)?;
                let Ty::Res(ok, _) = &ts[0] else {
                    return refuse();
                };
                match join_top(ok, &ts[1]) {
                    Some(t) => t,
                    None => return refuse(),
                }
            }
            MathF(_) | MathSign => {
                arity(1)?;
                if !matches!(ts[0], Ty::Int | Ty::Float) {
                    return refuse();
                }
                if b == MathSign { Ty::Int } else { Ty::Float }
            }
            MathPow | MathAtan2 | MathLog => {
                arity(2)?;
                if !ts.iter().all(|t| matches!(t, Ty::Int | Ty::Float)) {
                    return refuse();
                }
                if b == MathPow && ts[0] == Ty::Int && ts[1] == Ty::Int {
                    Ty::Int
                } else {
                    Ty::Float
                }
            }
            // Of Ints only: olang raises for a Float, which boxed code does.
            MathGcd | MathLcm | MathFactorial | MathIntOp(_) => {
                let n = match b {
                    MathFactorial => 1,
                    MathIntOp(id) => olang::stdlib::math::INT_OPS[id as usize].1,
                    _ => 2,
                };
                arity(n)?;
                if ts.iter().any(|t| *t != Ty::Int) {
                    return refuse();
                }
                Ty::Int
            }
            Sqrt | Sin | Cos | Round | Floor | Ceil | Trunc => {
                arity(1)?;
                if !ts[0].numeric() {
                    return refuse();
                }
                return numeric_call(name, ts).map_or_else(refuse, Ok);
            }
            MonotonicMs => {
                arity(0)?;
                Ty::Int
            }
            // Through `higher_order`.
            MapList | Filter | Fold | Find | Any | All | ColSortBy => return refuse(),
            StrLength | StrIsEmpty => {
                arity(1)?;
                if ts[0] != Ty::Str {
                    return refuse();
                }
                if b == StrLength { Ty::Int } else { Ty::Bool }
            }
            StrTrim | StrTrimStart | StrTrimEnd | StrChars | StrParseInt => {
                arity(1)?;
                if ts[0] != Ty::Str {
                    return refuse();
                }
                match b {
                    StrChars => Ty::List(Box::new(Ty::Str)),
                    StrParseInt => Ty::Res(Box::new(Ty::Int), Box::new(Ty::Str)),
                    _ => Ty::Str,
                }
            }
            StrContains | StrStarts | StrEnds | StrSplit | Split | StrIndexOf | StrCount => {
                arity(2)?;
                if ts[0] != Ty::Str || ts[1] != Ty::Str {
                    return refuse();
                }
                match b {
                    StrSplit | Split => Ty::List(Box::new(Ty::Str)),
                    StrIndexOf => Ty::opt(Ty::Int),
                    StrCount => Ty::Int,
                    _ => Ty::Bool,
                }
            }
            StrSubstring => {
                arity(3)?;
                if ts[0] != Ty::Str || ts[1] != Ty::Int || ts[2] != Ty::Int {
                    return refuse();
                }
                Ty::Str
            }
            StrReplace => {
                arity(3)?;
                if ts.iter().any(|t| *t != Ty::Str) {
                    return refuse();
                }
                Ty::Str
            }
            StrRepeat | StrCharAt => {
                arity(2)?;
                if ts[0] != Ty::Str || ts[1] != Ty::Int {
                    return refuse();
                }
                if b == StrRepeat {
                    Ty::Str
                } else {
                    Ty::opt(Ty::Str)
                }
            }
            StrJoin | Join => {
                arity(2)?;
                let ok = match &ts[0] {
                    Ty::List(e) if b == StrJoin => matches!(**e, Ty::Str | Ty::Bot),
                    Ty::List(e) => e.printable() && !matches!(**e, Ty::Opt(_)),
                    _ => false,
                };
                if !ok || ts[1] != Ty::Str {
                    return refuse();
                }
                Ty::Str
            }
            Contains | ColIndexOf => {
                arity(2)?;
                let Ty::List(e) = &ts[0] else { return refuse() };
                if !(**e == Ty::Bot
                    || (**e == ts[1] && matches!(ts[1], Ty::Int | Ty::Float | Ty::Bool | Ty::Str)))
                {
                    return refuse();
                }
                if b == Contains {
                    Ty::Bool
                } else {
                    Ty::opt(Ty::Int)
                }
            }
            First | Last => {
                arity(1)?;
                match &ts[0] {
                    Ty::List(e) => Ty::opt((**e).clone()),
                    Ty::Str => Ty::opt(Ty::Str),
                    _ => return refuse(),
                }
            }
            Reverse => {
                arity(1)?;
                let Ty::List(_) = &ts[0] else { return refuse() };
                ts[0].clone()
            }
            Sort => {
                arity(1)?;
                let Ty::List(e) = &ts[0] else { return refuse() };
                if !matches!(**e, Ty::Int | Ty::Float | Ty::Str | Ty::Bot) {
                    return refuse();
                }
                ts[0].clone()
            }
            Sum => {
                arity(1)?;
                // A Float list's sum is a Float, but an empty one's is the
                // Int 0: two kinds, so only Int lists for now.
                let Ty::List(e) = &ts[0] else { return refuse() };
                if !matches!(**e, Ty::Int | Ty::Bot) {
                    return refuse();
                }
                Ty::Int
            }
            Range => {
                if ts.is_empty() || ts.len() > 3 || ts.iter().any(|t| *t != Ty::Int) {
                    return refuse();
                }
                Ty::List(Box::new(Ty::Int))
            }
            Enumerate => {
                arity(1)?;
                let Ty::List(e) = &ts[0] else { return refuse() };
                if **e == Ty::Bot {
                    Ty::List(Box::new(Ty::Bot))
                } else {
                    Ty::List(Box::new(Ty::Tuple(vec![Ty::Int, (**e).clone()])))
                }
            }
            Take | Drop => {
                arity(2)?;
                let Ty::List(_) = &ts[0] else { return refuse() };
                if ts[1] != Ty::Int {
                    return refuse();
                }
                ts[0].clone()
            }
            ColSlice => {
                arity(3)?;
                let Ty::List(_) = &ts[0] else { return refuse() };
                if ts[1] != Ty::Int || ts[2] != Ty::Int {
                    return refuse();
                }
                ts[0].clone()
            }
            ColSet => {
                arity(3)?;
                match (&ts[0], &ts[1]) {
                    (Ty::List(e), Ty::Int) => match join(e, &ts[2]) {
                        Some(t) => Ty::List(Box::new(t)),
                        None => return refuse(),
                    },
                    _ => return refuse(),
                }
            }
            ColFilled => {
                arity(2)?;
                if ts[0] != Ty::Int || !(ts[1].scalar_or_str()) {
                    return refuse();
                }
                Ty::List(Box::new(ts[1].clone()))
            }
            MapGet | MapHas | MapRemove => {
                arity(2)?;
                if !matches!(ts[0], Ty::Map(_)) {
                    return refuse();
                }
                key_ok(&ts[1], line)?;
                match b {
                    MapGet => field_of(&ts[0], None, line)?,
                    MapHas => Ty::Bool,
                    _ => ts[0].clone(),
                }
            }
            MapGetOr => {
                arity(3)?;
                if !matches!(ts[0], Ty::Map(_)) {
                    return refuse();
                }
                key_ok(&ts[1], line)?;
                coalesce(&field_of(&ts[0], None, line)?, &ts[2], line)?
            }
            MapSet => {
                arity(3)?;
                let Ty::Map(v) = &ts[0] else {
                    return refuse();
                };
                key_ok(&ts[1], line)?;
                match join(v, &ts[2]) {
                    Some(t) => Ty::Map(Box::new(t)),
                    None => {
                        return Err(CompileError::at(
                            line,
                            format!(
                                "a map holding both {v} and {} is not compiled natively yet",
                                ts[2]
                            ),
                        ));
                    }
                }
            }
            MapLen | MapKeys | MapValues => {
                arity(1)?;
                let Ty::Map(v) = &ts[0] else {
                    return refuse();
                };
                match b {
                    MapLen => Ty::Int,
                    MapKeys => Ty::List(Box::new(Ty::Str)),
                    _ => Ty::List(v.clone()),
                }
            }
        })
    }
}

/// A map key the compiler handles: a String, or an Int or Bool (their
/// text). A Float key's text follows olang's number printing and is not
/// compiled yet.
fn key_ok(t: &Ty, line: u32) -> Result<(), CompileError> {
    match t {
        Ty::Str | Ty::Int | Ty::Bool | Ty::Bot => Ok(()),
        other => Err(CompileError::at(
            line,
            format!("a map key of {other} is not compiled natively yet"),
        )),
    }
}

/// The kind of `o.name` (or `map_get(o, k)` when `name` is None): a
/// record's field, `()` for a field it lacks, a map's value or `()`.
fn field_of(o: &Ty, name: Option<&String>, line: u32) -> Result<Ty, CompileError> {
    Ok(match o {
        Ty::Rec(fs) => match name.and_then(|n| fs.iter().find(|(m, _)| m == n)) {
            Some((_, t)) => t.clone(),
            None if name.is_some() => Ty::Unit,
            None => {
                return Err(CompileError::at(
                    line,
                    "reading a record's field by a computed key is not compiled natively yet",
                ));
            }
        },
        Ty::Map(v) => Ty::opt((**v).clone()),
        // Each shape's field, or `()` where a shape lacks it.
        Ty::Sum(ss) => {
            let Some(n) = name else {
                return Err(CompileError::at(
                    line,
                    "reading a record's field by a computed key is not compiled natively yet",
                ));
            };
            let mut t = Ty::Bot;
            for fs in ss {
                let ft = fs
                    .iter()
                    .find(|(m, _)| m == n)
                    .map_or(Ty::Unit, |(_, t)| t.clone());
                t = match join(&t, &ft) {
                    Some(t) => t,
                    None => {
                        return Err(CompileError::at(
                            line,
                            format!(
                                "`.{n}` is {t} in one shape and {ft} in another; not compiled natively yet"
                            ),
                        ));
                    }
                };
            }
            t
        }
        // A declared struct's field; one it lacks is olang's error where
        // the read runs.
        Ty::Struct(_, fs) => match name {
            Some(n) => fs
                .iter()
                .find(|(m, _)| m == n)
                .map_or(Ty::Bot, |(_, t)| t.clone()),
            None => {
                return Err(CompileError::at(
                    line,
                    "map_get of a struct is not compiled natively yet",
                ));
            }
        },
        // A field of `()` is `()`.
        Ty::Unit => Ty::Unit,
        Ty::Opt(inner) if matches!(**inner, Ty::Map(_) | Ty::Rec(_) | Ty::Bot) => {
            Ty::opt(field_of(inner, name, line)?)
        }
        Ty::Bot => Ty::Bot,
        other => {
            return Err(CompileError::at(
                line,
                match name {
                    Some(n) => format!("reading `.{n}` of {other} is not compiled natively yet"),
                    None => format!("map_get of {other} is not compiled natively yet"),
                },
            ));
        }
    })
}

/// The kind of `a ?? b`.
fn coalesce(a: &Ty, b: &Ty, line: u32) -> Result<Ty, CompileError> {
    Ok(match a {
        Ty::Opt(v) => match join_top(v, b) {
            Some(t) => t,
            None => {
                return Err(CompileError::at(
                    line,
                    format!("this `??` gives {v} or {b}; one kind is needed natively for now"),
                ));
            }
        },
        Ty::Unit => b.clone(),
        // `()` among its kinds: the others, or the default.
        Ty::Dyn(ms) if ms.contains(&Ty::Unit) => {
            let rest = dyn_of(ms.iter().filter(|m| **m != Ty::Unit).cloned().collect())
                .expect("a Dyn has two members");
            match join_top(&rest, b) {
                Some(t) => t,
                None => {
                    return Err(CompileError::at(
                        line,
                        format!(
                            "this `??` gives {rest} or {b}; one kind is needed natively for now"
                        ),
                    ));
                }
            }
        }
        // Not `()`: the default is never used.
        t => t.clone(),
    })
}

/// The operand an operation is split on when it is of several kinds:
/// indexing, a field, `for`, and a builtin's first argument (not the
/// printing ones, which take any kind as it is).
fn split_operand(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        K::Index(o, _) | K::Field(o, _) => Some(o),
        K::ForList { list, .. } => Some(list),
        K::Builtin(b, args)
            if !matches!(
                b,
                Builtin::Println
                    | Builtin::Print
                    | Builtin::ToString
                    | Builtin::Join
                    | Builtin::StrJoin
            ) =>
        {
            args.first()
        }
        _ => None,
    }
}

/// What olang does for operation `e` on a value of kind `m` that the
/// typed code does not compile: its type error, or `()`. None when olang
/// gives something else (the program is left to olang).
fn olang_case(e: &Expr, m: &Ty, inst: &Inst) -> Option<Case> {
    let name = m.kind_name();
    match &e.kind {
        K::Index(_, i) => {
            let it = inst.exprs.get(i.id)?;
            match (m, it) {
                (Ty::Unit, Ty::Str) => Some(Case::Unit),
                (_, Ty::Int) => match m {
                    Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Res(..) => Some(Case::Fail(
                        "Only lists, tuples, and strings can be indexed".into(),
                    )),
                    // a record has no field named by a number
                    Ty::Rec(_) => Some(Case::Unit),
                    _ => None,
                },
                (
                    Ty::Int
                    | Ty::Float
                    | Ty::Bool
                    | Ty::Str
                    | Ty::List(_)
                    | Ty::Tuple(_)
                    | Ty::Res(..),
                    Ty::Str,
                ) => Some(Case::Fail("Index must be an integer".into())),
                _ => None,
            }
        }
        K::Field(_, f) => match m {
            Ty::Unit => Some(Case::Unit),
            Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::List(_) | Ty::Tuple(_) | Ty::Res(..) => {
                Some(Case::Fail(format!(
                    "Cannot access field '{f}' on non-struct value"
                )))
            }
            _ => None,
        },
        K::ForList { .. } => match m {
            Ty::Unit | Ty::Int | Ty::Float | Ty::Bool | Ty::Res(..) => {
                Some(Case::Fail(format!("cannot iterate over a {name}")))
            }
            Ty::Map(_) | Ty::Rec(_) => Some(Case::Fail(format!(
                "cannot iterate over a {name} — iterate its pairs with `for (k, v) in entries(m)`"
            ))),
            _ => None,
        },
        K::Builtin(Builtin::Len, _) => match m {
            Ty::Unit | Ty::Int | Ty::Float | Ty::Bool | Ty::Res(..) | Ty::Map(_) | Ty::Rec(_) => {
                Some(Case::Fail(
                    "len: argument must be a list, string, or tuple".into(),
                ))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether a value of kind `t` (a `Dyn`) may be of kind `m` at run time.
pub fn may_be(t: &Ty, m: &Ty) -> bool {
    matches!(t, Ty::Dyn(ms) if ms.contains(m))
}

pub fn op_symbol(op: Op) -> &'static str {
    use Op::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Div => "/",
        Mod => "%",
        Eq => "==",
        Ne => "!=",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
    }
}

pub fn builtin_name(b: Builtin) -> &'static str {
    use Builtin::*;
    match b {
        Println => "println",
        Print => "print",
        ToString => "to_string",
        ToInt => "to_int",
        ToFloat => "to_float",
        Len => "len",
        Abs => "abs",
        Min => "min",
        Max => "max",
        Sqrt => "math.sqrt",
        Round => "math.round",
        Floor => "math.floor",
        Ceil => "math.ceil",
        Trunc => "math.trunc",
        Sin => "math.sin",
        Cos => "math.cos",
        MathF(i) => crate::ir::MATH_F[i as usize].name,
        TypeOf => "typeof",
        Concat => "concat",
        Head => "head",
        Tail => "tail",
        MapMerge => "map_merge",
        StrLastIndexOf => "str.last_index_of",
        ColUnique => "col.unique",
        Clamp => "clamp",
        UnwrapOr => "unwrap_or",
        Unwrap => "unwrap",
        IsOk => "is_ok",
        IsErr => "is_err",
        AssertFail(k) => [
            "assert_eq",
            "assert_ne",
            "assert",
            "assert_true",
            "assert_false",
        ][k as usize],
        StrPad(true) => "str.pad_start",
        StrPad(false) => "str.pad_end",
        StrFixed => "str.fixed",
        StrLines => "str.lines",
        MathPow => "math.pow",
        MathAtan2 => "math.atan2",
        MathLog => "math.log",
        MathSign => "math.sign",
        MathGcd => "math.gcd",
        MathLcm => "math.lcm",
        MathFactorial => "math.factorial",
        MathIntOp(i) => olang::stdlib::math::INT_OPS[i as usize].0,
        MonotonicMs => "time.monotonic_ms",
        ColSet => "col.set",
        ColFilled => "col.filled",
        MapGet => "map_get",
        MapGetOr => "map_get_or",
        MapHas => "map_has_key",
        MapSet => "map_set",
        MapRemove => "map_remove",
        MapLen => "map_len",
        MapKeys => "map_keys",
        MapValues => "map_values",
        MapList => "map",
        Filter => "filter",
        Fold => "fold",
        StrLength => "str.length",
        StrSubstring => "str.substring",
        StrContains => "str.contains",
        StrStarts => "str.starts_with",
        StrEnds => "str.ends_with",
        StrTrim => "str.trim",
        StrTrimStart => "str.trim_start",
        StrTrimEnd => "str.trim_end",
        StrSplit => "str.split",
        Split => "split",
        StrIndexOf => "str.index_of",
        StrReplace => "str.replace",
        StrRepeat => "str.repeat",
        StrJoin => "str.join",
        Join => "join",
        StrChars => "str.chars",
        StrParseInt => "str.parse_int",
        StrCharAt => "str.char_at",
        StrIsEmpty => "str.is_empty",
        StrCount => "str.count",
        Contains => "contains",
        First => "first",
        Last => "last",
        Reverse => "reverse",
        Sort => "sort",
        Sum => "sum",
        Range => "range",
        Enumerate => "enumerate",
        Take => "take",
        Drop => "drop",
        Find => "find",
        Any => "any",
        All => "all",
        ColSlice => "col.slice",
        ColIndexOf => "col.index_of",
        ColSortBy => "col.sort_by",
    }
}

/// Whether `assert_eq` compares two values of kinds `a` and `b` as the
/// typed `==` does: values of one kind (an empty list's or map's elements
/// have none), or an Int and a Float at the top, which olang compares as
/// numbers there and as different values inside a list.
fn comparable(a: &Ty, b: &Ty, top: bool) -> bool {
    match (a, b) {
        _ if a == b => true,
        (Ty::Bot, _) | (_, Ty::Bot) => true,
        (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int) => top,
        (Ty::List(x), Ty::List(y)) | (Ty::Map(x), Ty::Map(y)) => comparable(x, y, false),
        _ => false,
    }
}
