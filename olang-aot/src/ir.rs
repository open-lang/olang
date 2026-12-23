//! The compiler's own program form: olang's syntax tree with names
//! resolved, builtins recognized and the fused writes (`x = col.set(x, i,
//! v)`, `x = x + [v]`) made explicit. It is still untyped; `infer` gives
//! every expression and variable a type per instance of its function.

use std::sync::Arc;

pub type VarId = usize;
pub type FnId = usize;
pub type GlobalId = usize;

/// Where a value is stored: a function's local or a top-level binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Place {
    Local(VarId),
    Global(GlobalId),
}

#[derive(Debug)]
pub struct Program {
    /// The declared functions, then the lambdas.
    pub funcs: Vec<Func>,
    /// How many of them are declared.
    pub declared: usize,
    /// The top-level statements, as a function of no parameters.
    pub main: Func,
    pub globals: Vec<String>,
    /// Declared structs and enums, by the ids `K::Struct` and `K::Variant`
    /// name them with.
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    /// With more than one file, the files, the entry first; a function's
    /// `file` is its place here. Empty for a program of one file.
    pub files: Vec<SourceFile>,
    /// The file of each top-level `let`.
    pub global_files: Vec<usize>,
}

/// One of the files of a program of several (modules.rs).
#[derive(Debug, Clone)]
pub struct SourceFile {
    /// As a frame names it: `lib/geo.ol`.
    pub display: String,
    pub path: std::path::PathBuf,
    /// The lines of the files before it: the program numbers its lines on
    /// from there.
    pub base: u32,
}

impl Program {
    /// The file a place is in, and its line there.
    pub fn file_of(&self, place: u32) -> (usize, u32) {
        let line = crate::report::line_of(place);
        match self.files.iter().rposition(|f| f.base < line) {
            Some(k) => (k, line - self.files[k].base),
            None => (0, line),
        }
    }

    /// A frame's name for function `f`: with the file, when it is not the
    /// entry, as `olang run` names it (`area (lib/geo.ol)`).
    pub fn frame_name(&self, f: &Func) -> String {
        let name = if f.name == "lambda" {
            "<lambda>"
        } else {
            &f.name
        };
        match self.files.get(f.file) {
            Some(file) if f.file > 0 => format!("{name} ({})", file.display),
            _ => name.to_string(),
        }
    }
}

/// `type P = struct { x: Int, ... }`: its fields in declaration order,
/// each with the kind its annotation holds it to (None: not checked).
#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<(String, Option<Decl>)>,
}

/// `type E = enum { A, B(Int), ... }`: each variant's name and the
/// annotations of its payload (None for a type parameter).
#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<(String, Vec<Option<Decl>>)>,
}

#[derive(Debug)]
pub struct Func {
    pub name: String,
    /// A lambda's captured values come first, then its parameters.
    pub params: Vec<VarId>,
    /// Declared parameter kinds, checked against what inference finds.
    pub param_decls: Vec<Option<Decl>>,
    pub ret_decl: Option<Decl>,
    pub vars: Vec<String>,
    pub body: Expr,
    /// Expression ids run 0..n_exprs.
    pub n_exprs: usize,
    pub line: u32,
    /// The body is a block of located statements: an error in it is
    /// placed at its own statement. An expression body has none, and an
    /// error in it is placed at the statement that called it.
    pub located: bool,
    /// The file it is written in (`Program::files`).
    pub file: usize,
}

/// A type annotation the compiler can hold a static type to.
#[derive(Debug, Clone, PartialEq)]
pub enum Decl {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    /// `List` or `List<T>`: olang checks only that the value is a list.
    List,
    /// `Map` or `Map<K, V>`: a map or a record (olang's `Map` accepts both).
    Map,
    /// A declared struct's or enum's name.
    Named(String),
}

impl Decl {
    /// The kind as olang names it in a type error.
    pub fn name(&self) -> &str {
        match self {
            Decl::Int => "Int",
            Decl::Float => "Float",
            Decl::Bool => "Bool",
            Decl::Str => "String",
            Decl::Unit => "Unit",
            Decl::List => "List",
            Decl::Map => "Map",
            Decl::Named(n) => n,
        }
    }
}

#[derive(Debug)]
pub struct Expr {
    pub id: usize,
    pub line: u32,
    pub kind: K,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Op {
    /// The operator as olang's own tree names it.
    pub fn ast(self) -> olang::ast::BinaryOp {
        use olang::ast::BinaryOp as B;
        match self {
            Op::Add => B::Add,
            Op::Sub => B::Subtract,
            Op::Mul => B::Multiply,
            Op::Div => B::Divide,
            Op::Mod => B::Modulo,
            Op::Eq => B::Equal,
            Op::Ne => B::NotEqual,
            Op::Lt => B::LessThan,
            Op::Le => B::LessThanEqual,
            Op::Gt => B::GreaterThan,
            Op::Ge => B::GreaterThanEqual,
        }
    }
}

/// A `math` function of one number that gives a Float: olang's name, its
/// C with `X` for the argument (a double), and the domain olang checks
/// before computing it: the C condition (of `X`) that fails and olang's
/// message. A result that is not finite raises as olang's module does.
pub struct MathF {
    pub name: &'static str,
    pub c: &'static str,
    pub domain: Option<(&'static str, &'static str)>,
}

pub const MATH_F: &[MathF] = &[
    MathF {
        name: "math.cbrt",
        c: "cbrt(X)",
        domain: None,
    },
    MathF {
        name: "math.fract",
        c: "(X - trunc(X))",
        domain: None,
    },
    MathF {
        name: "math.tan",
        c: "tan(X)",
        domain: None,
    },
    MathF {
        name: "math.asin",
        c: "asin(X)",
        domain: Some((
            "!(X >= -1.0 && X <= 1.0)",
            "asin: input must be in range [-1, 1]",
        )),
    },
    MathF {
        name: "math.acos",
        c: "acos(X)",
        domain: Some((
            "!(X >= -1.0 && X <= 1.0)",
            "acos: input must be in range [-1, 1]",
        )),
    },
    MathF {
        name: "math.atan",
        c: "atan(X)",
        domain: None,
    },
    MathF {
        name: "math.sinh",
        c: "sinh(X)",
        domain: None,
    },
    MathF {
        name: "math.cosh",
        c: "cosh(X)",
        domain: None,
    },
    MathF {
        name: "math.tanh",
        c: "tanh(X)",
        domain: None,
    },
    MathF {
        name: "math.exp",
        c: "exp(X)",
        domain: None,
    },
    MathF {
        name: "math.exp2",
        c: "exp2(X)",
        domain: None,
    },
    MathF {
        name: "math.ln",
        c: "log(X)",
        domain: Some(("X <= 0.0", "ln: input must be positive")),
    },
    MathF {
        name: "math.log2",
        c: "log2(X)",
        domain: Some(("X <= 0.0", "log2: input must be positive")),
    },
    MathF {
        name: "math.log10",
        c: "log10(X)",
        domain: Some(("X <= 0.0", "log10: input must be positive")),
    },
    // `to_degrees` and `to_radians` multiply by a constant; cgen writes
    // the one Rust uses (`DEG`, `RAD`).
    MathF {
        name: "math.degrees",
        c: "(X * DEG)",
        domain: None,
    },
    MathF {
        name: "math.radians",
        c: "(X * RAD)",
        domain: None,
    },
];

/// `math`'s constants, as olang defines them.
/// The assertions `AssertFail` reports, by its number.
pub const ASSERT_EQ: u8 = 0;
pub const ASSERT_NE: u8 = 1;
pub const ASSERT: u8 = 2;
pub const ASSERT_TRUE: u8 = 3;
pub const ASSERT_FALSE: u8 = 4;

pub fn math_constant(name: &str) -> Option<f64> {
    use std::f64::consts;
    Some(match name {
        "PI" => consts::PI,
        "E" => consts::E,
        "TAU" => consts::TAU,
        "SQRT_2" => consts::SQRT_2,
        "SQRT_3" => 3_f64.sqrt(),
        "LN_2" => consts::LN_2,
        "LN_10" => consts::LN_10,
        "LOG2_E" => consts::LOG2_E,
        "LOG10_E" => consts::LOG10_E,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Println,
    Print,
    ToString,
    ToInt,
    ToFloat,
    Len,
    Abs,
    Min,
    Max,
    Sqrt,
    Round,
    Floor,
    Ceil,
    Trunc,
    Sin,
    Cos,
    /// One of `MATH_F`: a `math` function of one number giving a Float.
    MathF(u8),
    /// `math.pow`: two Ints give an Int, anything else a Float.
    MathPow,
    MathAtan2,
    MathLog,
    MathSign,
    MathGcd,
    MathLcm,
    MathFactorial,
    /// One of olang's `math::INT_OPS` (`math.wrapping_add` and the
    /// rest), by its place there.
    MathIntOp(u8),
    TypeOf,
    Clamp,
    UnwrapOr,
    /// `concat(xs, ys)`: `xs + ys` of two lists.
    Concat,
    Head,
    Tail,
    MapMerge,
    StrLastIndexOf,
    ColUnique,
    /// `unwrap(r)`, `is_ok(r)`, `is_err(r)` of a Result.
    Unwrap,
    IsOk,
    IsErr,
    /// A failed assertion (`ASSERT_EQ` and the rest): its values, then the
    /// message when the assertion was given one. Never returns.
    AssertFail(u8),
    /// `str.pad_start` (true) and `str.pad_end`.
    StrPad(bool),
    StrFixed,
    StrLines,
    MonotonicMs,
    ColSet,
    ColFilled,
    MapGet,
    MapGetOr,
    MapHas,
    MapSet,
    MapRemove,
    MapLen,
    MapKeys,
    MapValues,
    /// `map(xs, f)`, `filter(xs, f)`, `fold(xs, init, f)` over a list.
    MapList,
    Filter,
    Fold,
    /// The string and collection library.
    StrLength,
    StrSubstring,
    StrContains,
    StrStarts,
    StrEnds,
    StrTrim,
    StrTrimStart,
    StrTrimEnd,
    StrSplit,
    Split,
    StrIndexOf,
    StrReplace,
    StrRepeat,
    StrJoin,
    Join,
    StrChars,
    StrParseInt,
    StrCharAt,
    StrIsEmpty,
    StrCount,
    Contains,
    First,
    Last,
    Reverse,
    Sort,
    Sum,
    Range,
    Enumerate,
    Take,
    Drop,
    Find,
    Any,
    All,
    ColSlice,
    ColIndexOf,
    ColSortBy,
}

#[derive(Debug)]
pub enum TPart {
    Lit(String),
    Val(Expr),
}

#[derive(Debug)]
pub enum K {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Arc<String>),
    Unit,
    Read(Place),
    /// `let` (a fresh binding) and assignment both store; a `let`'s place
    /// is new, so the two differ only in what the lowering allowed.
    Store(Place, Box<Expr>),
    /// `x = col.set(x, i, v)` / `x[i] = v`: one element written, in place
    /// when `x` is the list's only owner.
    ListSet {
        place: Place,
        index: Box<Expr>,
        value: Box<Expr>,
        subscript: bool,
    },
    /// A value held to a declared type (`let x: Int = ...`).
    /// A `let`'s declared kind, with the name it binds (for the error
    /// when a value of several kinds turns out to be another).
    Check(Box<Expr>, Decl, Arc<String>),
    Block(Vec<Expr>),
    If {
        cond: Box<Expr>,
        then: Box<Expr>,
        els: Option<Box<Expr>>,
        /// The `if`'s value is used; otherwise its branches may disagree.
        valued: bool,
    },
    While(Box<Expr>, Box<Expr>),
    Loop(Box<Expr>),
    ForRange {
        var: VarId,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        body: Box<Expr>,
    },
    ForList {
        var: VarId,
        list: Box<Expr>,
        body: Box<Expr>,
    },
    /// `map(a..b, (v) => body)`: a list built element by element.
    MapRange {
        var: VarId,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        body: Box<Expr>,
        /// The lambda's `Func::located`.
        located: bool,
    },
    Break,
    Continue,
    Return(Option<Box<Expr>>),
    Bin(Op, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Call(FnId, Vec<Expr>),
    Builtin(Builtin, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    List(Vec<Expr>),
    Template(Vec<TPart>),
    /// `#{ k: v, ... }`: keys and values in the order written.
    Map(Vec<(Expr, Expr)>),
    /// `{ name: v, ... }`: an anonymous record.
    Rec(Vec<(String, Expr)>),
    /// `#{ ...a, "k": v }` / `{ ...r, k: v }`: each part a map (or record)
    /// value or literal, laid down in order, a later key winning. `map`
    /// says which kind the result is.
    Spread {
        map: bool,
        parts: Vec<Expr>,
    },
    /// `o.name`: a record's field, or a map's key (`map_get(o, "name")`).
    Field(Box<Expr>, String),
    /// `a ?? b`: `b`, evaluated only when `a` is `()`.
    Coalesce(Box<Expr>, Box<Expr>),
    /// `for (k, v) in entries(m)`, either name possibly `_`.
    ForMap {
        key: Option<VarId>,
        val: Option<VarId>,
        map: Box<Expr>,
        body: Box<Expr>,
    },
    /// A function as a value: a lambda (its function and the values it
    /// captures, evaluated where it is made) or a named function (no
    /// captures).
    Lambda(FnId, Vec<Expr>),
    /// Calling a function value with these arguments.
    CallValue(Box<Expr>, Vec<Expr>),
    /// `(a, b, ...)`, two or more items.
    Tuple(Vec<Expr>),
    Ok(Box<Expr>),
    Err(Box<Expr>),
    /// `r?`: the value inside `Ok`, or the function returns the `Err`.
    Try(Box<Expr>),
    /// `P { x: .. }`: a declared struct (by id), its values in the order
    /// written, each with its field's slot.
    Struct(usize, Vec<(usize, Expr)>),
    /// An enum value: the enum's id, the variant's number, its payload.
    Variant(usize, usize, Vec<Expr>),
    /// `match`, and a destructuring `let` (one arm, valued false). The
    /// value is stored in `var` first, so the arms read it from a local
    /// the function owns.
    Match {
        var: VarId,
        value: Box<Expr>,
        arms: Vec<Arm>,
        valued: bool,
    },
}

#[derive(Debug)]
pub struct Arm {
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
}

/// A pattern, its names resolved to the locals they bind.
#[derive(Debug, Clone)]
pub enum Pat {
    Wild,
    Bind(VarId),
    Int(i64),
    Bool(bool),
    Str(Arc<String>),
    Unit,
    /// An Int in `lo..hi` (or `lo..=hi`).
    Range {
        lo: i64,
        hi: i64,
        inclusive: bool,
    },
    /// A tuple of these items, or a list of their number.
    Tuple(Vec<Pat>),
    /// A list: these items first, then (with `rest`) any more, bound to
    /// the local when there is one.
    List {
        items: Vec<Pat>,
        rest: Option<Option<VarId>>,
    },
    Ok(Box<Pat>),
    Err(Box<Pat>),
    /// An enum's variant (enum id, variant number) and its payload.
    Variant(usize, usize, Vec<Pat>),
    /// A struct or record with these fields (`P { x, y: 0 }`, `{ a }`).
    Fields(Vec<(String, Pat)>),
    /// Alternatives that bind nothing.
    Or(Vec<Pat>),
}
