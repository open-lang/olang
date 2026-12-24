//! From olang's syntax tree to the compiler's program form.
//!
//! The lowering resolves every name (a function's locals, the program's
//! top-level bindings, its functions and the builtins the compiler knows),
//! and refuses, with the line and a plain reason, anything the native
//! compiler does not handle yet. Refusing is the rule: the compiler never
//! guesses at a construct's meaning, so a program it accepts means what it
//! means under `olang run`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use olang::ast::{
    self, Argument, BinaryOp, Expr as AExpr, Pattern, ShareDecl, Statement, TemplatePart, UnaryOp,
};

use crate::CompileError;
use crate::ir::*;
use crate::report::{self, place};

/// One file of a program, for `lower_files`.
pub struct File<'a> {
    pub program: &'a ast::Program,
    /// The lines of the files before it (modules.rs).
    pub base: u32,
}

pub fn lower(program: &ast::Program) -> Result<Program, CompileError> {
    lower_files(&[File { program, base: 0 }], &HashMap::new())
}

/// What a name bound at a file's top level stands for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Fn(FnId),
    Global(GlobalId),
    /// A file its `use` names, bound to the path's last name (`geo` for
    /// `use lib.geo`).
    Module(usize),
}

/// The names a file binds at its top level.
#[derive(Default)]
struct Scope {
    fns: HashMap<String, FnId>,
    /// Its own top-level `let`s; None for a name bound more than once.
    globals: HashMap<String, Option<GlobalId>>,
    /// What its `use`s bind.
    imports: HashMap<String, Item>,
    /// What it shares.
    shares: HashMap<String, Item>,
    /// The id of its first top-level `let`.
    first_global: GlobalId,
}

/// A program of one or more files (modules.rs): `uses` gives the file
/// each top-level `use` names, by its file and path.
pub fn lower_files(
    files: &[File<'_>],
    uses: &HashMap<(usize, Vec<String>), usize>,
) -> Result<Program, CompileError> {
    // Functions first: a top-level function may be called before (or from
    // a function declared before) its declaration.
    let mut decls: Vec<&ast::FunctionDecl> = Vec::new();
    let mut fn_lines: Vec<u32> = Vec::new();
    let mut fn_files: Vec<usize> = Vec::new();
    let mut globals: Vec<String> = Vec::new();
    let mut global_files: Vec<usize> = Vec::new();
    let types = declared_types(files[0].program)?;
    let mut scopes: Vec<Scope> = Vec::new();
    for (m, file) in files.iter().enumerate() {
        let mut sc = Scope {
            first_global: globals.len(),
            ..Default::default()
        };
        let mut line = 0;
        for st in &file.program.statements {
            let (l, st) = unlocate_in(st, line, file.base);
            line = l;
            let shared = matches!(st, Statement::ShareDecl(_));
            match st {
                Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                    if types.variant(&f.name).is_some() {
                        return Err(CompileError::at(
                            line,
                            format!(
                                "the function `{}` has an enum variant's name; not compiled natively yet",
                                f.name
                            ),
                        ));
                    }
                    if sc.fns.insert(f.name.clone(), decls.len()).is_some() {
                        return Err(CompileError::at(
                            line,
                            format!("function `{}` is declared twice", f.name),
                        ));
                    }
                    if shared {
                        sc.shares.insert(f.name.clone(), Item::Fn(decls.len()));
                    }
                    decls.push(f);
                    fn_lines.push(line);
                    fn_files.push(m);
                }
                Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d)) => {
                    match &d.pattern {
                        Pattern::Identifier(name) => {
                            let g = globals.len();
                            globals.push(name.clone());
                            global_files.push(m);
                            // A function sees a top-level binding by name;
                            // one bound twice at the top level would depend
                            // on when the function runs, so it is refused
                            // where a function reads it.
                            sc.globals
                                .entry(name.clone())
                                .and_modify(|e| *e = None)
                                .or_insert(Some(g));
                            if shared {
                                sc.shares.insert(name.clone(), Item::Global(g));
                            }
                        }
                        _ if shared => {
                            return Err(CompileError::at(
                                line,
                                "a shared destructuring `let` is not compiled natively yet",
                            ));
                        }
                        _ => {}
                    }
                }
                Statement::TypeDecl(t) | Statement::ShareDecl(ShareDecl::Type(t)) if m > 0 => {
                    return Err(CompileError::at(
                        line,
                        format!(
                            "the type `{}`, declared in an imported file, is not compiled natively yet",
                            t.name
                        ),
                    ));
                }
                Statement::ShareDecl(ShareDecl::Use(_)) if m > 0 => {
                    return Err(CompileError::at(
                        line,
                        "`share use` in an imported file is not compiled natively yet",
                    ));
                }
                _ => {}
            }
        }
        for (name, item) in &sc.shares {
            if let Item::Global(_) = item
                && sc.globals.get(name) == Some(&None)
            {
                return Err(CompileError::at(
                    file.base + 1,
                    format!(
                        "the shared `{name}` is bound more than once; not compiled natively yet"
                    ),
                ));
            }
        }
        scopes.push(sc);
    }
    // What each file's `use`s bind: the module's name, and the names asked
    // for (all it shares for `*`).
    for (m, file) in files.iter().enumerate() {
        for (at, u) in crate::modules::top_uses(file.program) {
            let at = report::line_of(at) + file.base;
            let dotted = u.path.join(".");
            let Some(&t) = uses.get(&(m, u.path.clone())) else {
                return Err(CompileError::at(at, "`use` is not compiled natively yet"));
            };
            let mut bound: Vec<(String, Item)> = Vec::new();
            if let Some(last) = u.namespace() {
                bound.push((last.clone(), Item::Module(t)));
            }
            let shares = &scopes[t].shares;
            for item in &u.items {
                let (name, alias) = match item {
                    ast::UseItem::Specific(n) => (n, n),
                    ast::UseItem::Aliased { name, alias } => (name, alias),
                    ast::UseItem::Wildcard => {
                        let mut all: Vec<(&String, &Item)> = shares.iter().collect();
                        all.sort_by(|a, b| a.0.cmp(b.0));
                        bound.extend(all.into_iter().map(|(n, i)| (n.clone(), *i)));
                        continue;
                    }
                };
                match shares.get(name) {
                    Some(i) => bound.push((alias.clone(), *i)),
                    None => {
                        return Err(CompileError::at(
                            at,
                            format!("`{name}` is not shared by {dotted}; not compiled natively"),
                        ));
                    }
                }
            }
            let sc = &mut scopes[m];
            for (name, item) in bound {
                if sc.fns.contains_key(&name) || sc.globals.contains_key(&name) {
                    return Err(CompileError::at(
                        at,
                        format!(
                            "importing `{name}` would replace the file's own `{name}`; not compiled natively"
                        ),
                    ));
                }
                if types.is_type(&name) || types.variant(&name).is_some() {
                    return Err(CompileError::at(
                        at,
                        format!(
                            "importing `{name}`, a type's name here, is not compiled natively yet"
                        ),
                    ));
                }
                // a later import of a name replaces an earlier one, as
                // under `olang run`; every `use` comes before the code
                // that could read it (`top_level`)
                sc.imports.insert(name, item);
            }
        }
    }
    let shared = Shared {
        scopes: &scopes,
        decls: &decls,
        types: &types,
        lambdas: RefCell::new(Vec::new()),
    };

    let mut funcs = Vec::new();
    for ((f, &fline), &m) in decls.iter().zip(&fn_lines).zip(&fn_files) {
        let mut cx = FnCx::new(&shared, false, fline, m, files[m].base);
        let mut params = Vec::new();
        let mut param_decls = Vec::new();
        let mut seen = HashSet::new();
        for p in &f.parameters {
            if !seen.insert(p.name.clone()) {
                return Err(CompileError::at(
                    fline,
                    format!("parameter `{}` appears twice", p.name),
                ));
            }
            let v = cx.declare(&p.name, false);
            params.push(v);
            param_decls.push(match &p.type_annotation {
                Some(t) => Some(decl_of(t, fline, &types)?),
                None => None,
            });
        }
        if !f.type_params.is_empty() {
            return Err(CompileError::at(
                fline,
                "generic functions are not compiled natively yet",
            ));
        }
        let ret_decl = match &f.return_type {
            Some(t) => Some(decl_of(t, fline, &types)?),
            None => None,
        };
        let body = cx.expr(&f.body, true)?;
        funcs.push(Func {
            name: f.name.clone(),
            params,
            param_decls,
            ret_decl,
            vars: cx.vars,
            body,
            n_exprs: cx.next_expr,
            line: fline,
            located: is_located(&f.body),
            file: m,
        });
    }

    let mut cx = FnCx::new(&shared, true, 0, 0, 0);
    let mut items = Vec::new();
    let mut run = vec![false; files.len()];
    run[0] = true;
    top_level(&mut cx, files, 0, uses, &mut run, &mut items, &globals)?;
    let body = cx.mk(K::Block(items));
    // Lambdas follow the declared functions, in the order they were met.
    funcs.extend(shared.lambdas.take());
    let main = Func {
        name: "main".into(),
        params: vec![],
        param_decls: vec![],
        ret_decl: None,
        vars: cx.vars,
        body,
        n_exprs: cx.next_expr,
        line: 0,
        located: true,
        file: 0,
    };
    Ok(Program {
        funcs,
        declared: decls.len(),
        main,
        globals,
        structs: types.structs,
        enums: types.enums,
        files: Vec::new(),
        global_files,
    })
}

/// The top-level statements of file `m`, into `items`. A `use` of a file
/// not run yet runs that file's there, as `olang run` loads a module
/// where it is first used.
fn top_level(
    cx: &mut FnCx<'_>,
    files: &[File<'_>],
    m: usize,
    uses: &HashMap<(usize, Vec<String>), usize>,
    run: &mut Vec<bool>,
    items: &mut Vec<Expr>,
    globals: &[String],
) -> Result<(), CompileError> {
    let saved_scopes = std::mem::replace(&mut cx.scopes, vec![HashMap::new()]);
    let saved_module = std::mem::replace(&mut cx.module, m);
    let saved_base = std::mem::replace(&mut cx.base, files[m].base);
    let mut next_global = cx.sh.scopes[m].first_global;
    let mut code = false;
    let mut line = 0;
    for st in &files[m].program.statements {
        let (l, st) = unlocate_in(st, line, files[m].base);
        line = l;
        cx.line = line;
        match st {
            Statement::FunctionDecl(_)
            | Statement::TypeDecl(_)
            | Statement::ShareDecl(ShareDecl::Function(_)) => {}
            Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u)) => {
                // a function could reach what it imports before it runs
                if code {
                    return cx
                        .err("a `use` after the top level's code is not compiled natively yet");
                }
                let Some(&t) = uses.get(&(m, u.path.clone())) else {
                    return cx.err("`use` is not compiled natively yet");
                };
                if !run[t] {
                    run[t] = true;
                    top_level(cx, files, t, uses, run, items, globals)?;
                    cx.line = line;
                }
            }
            Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d))
                if matches!(d.pattern, Pattern::Identifier(_)) =>
            {
                code = true;
                let Pattern::Identifier(name) = &d.pattern else {
                    unreachable!()
                };
                cx.not_a_variant(name)?;
                let value = cx.let_value(d)?;
                let g = next_global;
                next_global += 1;
                debug_assert_eq!(&globals[g], name);
                cx.scopes[0].insert(name.clone(), Binding::Place(Place::Global(g), d.mutable));
                items.push(cx.mk(K::Store(Place::Global(g), Box::new(value))));
            }
            _ => {
                code = true;
                items.push(cx.stmt(st, false)?);
            }
        }
    }
    cx.scopes = saved_scopes;
    cx.module = saved_module;
    cx.base = saved_base;
    Ok(())
}

/// The program's declared structs and enums.
struct Types {
    structs: Vec<StructDef>,
    enums: Vec<EnumDef>,
}

impl Types {
    fn strukt(&self, name: &str) -> Option<usize> {
        self.structs.iter().position(|s| s.name == name)
    }
    /// A variant's enum and number.
    fn variant(&self, name: &str) -> Option<(usize, usize)> {
        self.enums.iter().enumerate().find_map(|(e, d)| {
            d.variants
                .iter()
                .position(|(v, _)| v == name)
                .map(|v| (e, v))
        })
    }
    fn is_type(&self, name: &str) -> bool {
        self.strukt(name).is_some() || self.enums.iter().any(|e| e.name == name)
    }
}

/// Collect the top-level `type` declarations: structs and enums (an alias
/// declares no value and is skipped; any other kind is refused).
fn declared_types(program: &ast::Program) -> Result<Types, CompileError> {
    let mut decls: Vec<(u32, &ast::TypeDecl)> = Vec::new();
    let mut line = 0;
    for st in &program.statements {
        let (l, st) = unlocate(st, line);
        line = l;
        if let Statement::TypeDecl(t) = st {
            decls.push((line, t));
        }
    }
    let mut types = Types {
        structs: Vec::new(),
        enums: Vec::new(),
    };
    // Names first, so a field may be annotated with a type declared later.
    let mut names: Vec<&str> = Vec::new();
    for (line, t) in &decls {
        if matches!(t.definition, ast::TypeDefinition::Alias { .. }) {
            continue;
        }
        if names.contains(&t.name.as_str()) {
            return Err(CompileError::at(
                *line,
                format!("the type `{}` is declared twice", t.name),
            ));
        }
        names.push(&t.name);
        match &t.definition {
            ast::TypeDefinition::Struct { .. } => types.structs.push(StructDef {
                name: t.name.clone(),
                fields: Vec::new(),
            }),
            ast::TypeDefinition::Enum { .. } => types.enums.push(EnumDef {
                name: t.name.clone(),
                variants: Vec::new(),
            }),
            _ => {
                return Err(CompileError::at(
                    *line,
                    format!("the union type `{}` is not compiled natively yet", t.name),
                ));
            }
        }
    }
    for (line, t) in &decls {
        let line = *line;
        // A type parameter's annotation checks nothing.
        let decl = |a: &ast::TypeAnnotation, types: &Types| -> Result<Option<Decl>, CompileError> {
            match a {
                ast::TypeAnnotation::TypeVariable(_) => Ok(None),
                ast::TypeAnnotation::Custom(n) if t.type_params.contains(n) => Ok(None),
                a => decl_of(a, line, types).map(Some),
            }
        };
        match &t.definition {
            ast::TypeDefinition::Struct { fields } => {
                if !t.type_params.is_empty() {
                    return Err(CompileError::at(
                        line,
                        format!(
                            "the generic struct `{}` is not compiled natively yet",
                            t.name
                        ),
                    ));
                }
                let mut out: Vec<(String, Option<Decl>)> = Vec::new();
                for f in fields {
                    if out.iter().any(|(n, _)| *n == f.name) {
                        return Err(CompileError::at(
                            line,
                            format!("the field `{}` is declared twice", f.name),
                        ));
                    }
                    out.push((f.name.clone(), decl(&f.field_type, &types)?));
                }
                let id = types.strukt(&t.name).expect("declared above");
                types.structs[id].fields = out;
            }
            ast::TypeDefinition::Enum { variants } => {
                let mut out: Vec<(String, Vec<Option<Decl>>)> = Vec::new();
                for v in variants {
                    if out.iter().any(|(n, _)| *n == v.name) || types.variant(&v.name).is_some() {
                        return Err(CompileError::at(
                            line,
                            format!("the variant `{}` is declared twice", v.name),
                        ));
                    }
                    let mut payload = Vec::new();
                    for a in v.data.iter().flatten() {
                        payload.push(decl(a, &types)?);
                    }
                    out.push((v.name.clone(), payload));
                }
                let id = types
                    .enums
                    .iter()
                    .position(|e| e.name == t.name)
                    .expect("declared above");
                types.enums[id].variants = out;
            }
            _ => {}
        }
    }
    Ok(types)
}

fn unlocate(st: &Statement, line: u32) -> (u32, &Statement) {
    unlocate_in(st, line, 0)
}

/// `unlocate` in a file whose lines are numbered on from `base`.
fn unlocate_in(st: &Statement, line: u32, base: u32) -> (u32, &Statement) {
    match st {
        Statement::Located { line, column, stmt } => {
            unlocate_in(stmt, place(*line + base, *column), base)
        }
        other => (line, other),
    }
}

fn decl_of(t: &ast::TypeAnnotation, line: u32, types: &Types) -> Result<Decl, CompileError> {
    use ast::TypeAnnotation as T;
    Ok(match t {
        T::Custom(n) if types.is_type(n) => Decl::Named(n.clone()),
        T::Int => Decl::Int,
        T::Float => Decl::Float,
        T::Bool => Decl::Bool,
        T::String => Decl::Str,
        T::Unit => Decl::Unit,
        T::List(_) => Decl::List,
        T::Generic { base_type, .. } if base_type == "List" => Decl::List,
        T::Custom(n) if n == "List" => Decl::List,
        T::Map { .. } => Decl::Map,
        T::Generic { base_type, .. } if base_type == "Map" => Decl::Map,
        T::Custom(n) if n == "Map" => Decl::Map,
        other => {
            return Err(CompileError::at(
                line,
                format!("the annotation `{:?}` is not compiled natively yet", other),
            ));
        }
    })
}

struct Shared<'a> {
    /// Each file's top-level names.
    scopes: &'a [Scope],
    decls: &'a [&'a ast::FunctionDecl],
    types: &'a Types,
    /// The lambdas lowered so far; lambda `i` is function `decls.len() + i`.
    lambdas: RefCell<Vec<Func>>,
}

#[derive(Clone, Copy)]
enum Binding {
    /// A place, and whether it may be assigned.
    Place(Place, bool),
    /// A local of the function a lambda is written in, captured when the
    /// lambda reads it; whether it is `let mut`.
    Outer(bool),
    /// The local a `let` is binding while its value (holding this lambda)
    /// is made: olang lets the lambda see it, captured by value it would
    /// not exist yet.
    Unbound,
}

struct FnCx<'a> {
    sh: &'a Shared<'a>,
    is_main: bool,
    /// The file the code is in, and the lines of the files before it.
    module: usize,
    base: u32,
    vars: Vec<String>,
    scopes: Vec<HashMap<String, Binding>>,
    next_expr: usize,
    line: u32,
    loops: usize,
    in_lambda: bool,
    /// In a lambda: the locals of the code around it it may capture, and
    /// whether each is `let mut`.
    outer: HashMap<String, bool>,
    /// The locals captured so far, by name, in the order of the lambda's
    /// first parameters.
    captured: Vec<(String, VarId)>,
    /// The locals whose `let` value is being lowered, innermost last.
    binding: Vec<String>,
    /// In a lambda: the names of `binding` around it (see
    /// `Binding::Unbound`).
    unbound: HashSet<String>,
}

fn builtin_of(name: &str) -> Option<Builtin> {
    use Builtin::*;
    Some(match name {
        "println" => Println,
        "print" => Print,
        "to_string" | "show" => ToString,
        "to_int" => ToInt,
        "to_float" => ToFloat,
        "len" => Len,
        "abs" | "math.abs" => Abs,
        "min" | "math.min" => Min,
        "max" | "math.max" => Max,
        "math.sqrt" => Sqrt,
        "math.round" => Round,
        "math.floor" => Floor,
        "math.ceil" => Ceil,
        "math.trunc" => Trunc,
        "math.sin" => Sin,
        "math.cos" => Cos,
        "typeof" => TypeOf,
        "skip" | "col.drop" => Drop,
        "col.take" => Take,
        "concat" => Concat,
        "head" => Head,
        "tail" => Tail,
        "map_merge" => MapMerge,
        "str.last_index_of" => StrLastIndexOf,
        "col.unique" => ColUnique,
        "clamp" => Clamp,
        "unwrap_or" => UnwrapOr,
        "unwrap" => Unwrap,
        "is_ok" => IsOk,
        "is_err" => IsErr,
        "str.pad_start" => StrPad(true),
        "str.pad_end" => StrPad(false),
        "str.fixed" => StrFixed,
        "str.lines" => StrLines,
        "math.pow" => MathPow,
        "math.atan2" => MathAtan2,
        "math.log" => MathLog,
        "math.sign" => MathSign,
        "math.gcd" => MathGcd,
        "math.lcm" => MathLcm,
        "math.factorial" => MathFactorial,
        _ if crate::ir::MATH_F.iter().any(|m| m.name == name) => {
            MathF(crate::ir::MATH_F.iter().position(|m| m.name == name)? as u8)
        }
        _ if olang::stdlib::math::int_op_id(name).is_some() && name.starts_with("math.") => {
            MathIntOp(olang::stdlib::math::int_op_id(name)? as u8)
        }
        "time.monotonic_ms" => MonotonicMs,
        "col.set" => ColSet,
        "col.filled" => ColFilled,
        "map_get" => MapGet,
        "map_get_or" => MapGetOr,
        "map_has_key" => MapHas,
        "map_set" => MapSet,
        "map_remove" => MapRemove,
        "map_len" => MapLen,
        "map_keys" => MapKeys,
        "map_values" => MapValues,
        "map" => MapList,
        "filter" => Filter,
        "fold" => Fold,
        "str.length" => StrLength,
        "str.substring" => StrSubstring,
        "str.contains" => StrContains,
        "str.starts_with" => StrStarts,
        "str.ends_with" => StrEnds,
        "str.trim" => StrTrim,
        "str.trim_start" => StrTrimStart,
        "str.trim_end" => StrTrimEnd,
        "str.split" => StrSplit,
        "split" => Split,
        "str.index_of" => StrIndexOf,
        "str.replace" => StrReplace,
        "str.repeat" => StrRepeat,
        "str.join" => StrJoin,
        "join" => Join,
        "str.chars" => StrChars,
        "str.parse_int" => StrParseInt,
        "str.char_at" => StrCharAt,
        "str.is_empty" => StrIsEmpty,
        "str.count" => StrCount,
        "contains" => Contains,
        "first" => First,
        "last" => Last,
        "reverse" => Reverse,
        "sort" => Sort,
        "sum" => Sum,
        "range" => Range,
        "enumerate" => Enumerate,
        "take" => Take,
        "drop" => Drop,
        "find" => Find,
        "any" => Any,
        "all" => All,
        "col.slice" => ColSlice,
        "col.index_of" => ColIndexOf,
        "col.sort_by" => ColSortBy,
        "starts_with" => StrStarts,
        "ends_with" => StrEnds,
        _ => return None,
    })
}

impl<'a> FnCx<'a> {
    fn new(sh: &'a Shared<'a>, is_main: bool, line: u32, module: usize, base: u32) -> Self {
        FnCx {
            sh,
            is_main,
            module,
            base,
            vars: Vec::new(),
            scopes: vec![HashMap::new()],
            next_expr: 0,
            line,
            loops: 0,
            in_lambda: false,
            outer: HashMap::new(),
            captured: Vec::new(),
            binding: Vec::new(),
            unbound: HashSet::new(),
        }
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T, CompileError> {
        Err(CompileError::at(self.line, msg))
    }

    fn mk(&mut self, kind: K) -> Expr {
        let id = self.next_expr;
        self.next_expr += 1;
        Expr {
            id,
            line: self.line,
            kind,
        }
    }

    fn declare(&mut self, name: &str, mutable: bool) -> VarId {
        let v = self.hidden(name);
        self.scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), Binding::Place(Place::Local(v), mutable));
        v
    }

    /// A local no name reaches (a `match`'s value).
    fn hidden(&mut self, name: &str) -> VarId {
        let v = self.vars.len();
        self.vars.push(name.to_string());
        v
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        for s in self.scopes.iter().rev() {
            if let Some(b) = s.get(name) {
                return Some(*b);
            }
        }
        if self.unbound.contains(name) {
            return Some(Binding::Unbound);
        }
        if let Some((_, v)) = self.captured.iter().find(|(n, _)| n == name) {
            return Some(Binding::Place(Place::Local(*v), false));
        }
        if let Some(mutable) = self.outer.get(name) {
            return Some(Binding::Outer(*mutable));
        }
        if !self.is_main {
            match self.global_named(name) {
                // Functions only read top-level bindings.
                Some(Some(g)) => return Some(Binding::Place(Place::Global(g), false)),
                Some(None) => return None,
                None => {}
            }
        } else if let Some(Item::Global(g)) = self.scope().imports.get(name) {
            return Some(Binding::Place(Place::Global(*g), false));
        }
        None
    }

    /// The names this code's file binds at its top level.
    fn scope(&self) -> &Scope {
        &self.sh.scopes[self.module]
    }

    /// The function a name names in this file: its own, or one imported.
    fn fn_named(&self, name: &str) -> Option<FnId> {
        let sc = self.scope();
        sc.fns.get(name).copied().or(match sc.imports.get(name) {
            Some(Item::Fn(f)) => Some(*f),
            _ => None,
        })
    }

    /// The top-level `let` a name names in this file (None inside: its own
    /// bound more than once).
    fn global_named(&self, name: &str) -> Option<Option<GlobalId>> {
        let sc = self.scope();
        match sc.globals.get(name) {
            Some(g) => Some(*g),
            None => match sc.imports.get(name) {
                Some(Item::Global(g)) => Some(Some(*g)),
                _ => None,
            },
        }
    }

    /// What `m.name` names when `m` is the name of a file this one imports
    /// (and no local): what that file shares as `name`. None when `m` is
    /// no such name.
    fn member(&self, object: &AExpr, field: &str) -> Result<Option<Item>, CompileError> {
        let Some(m) = ident_name(object) else {
            return Ok(None);
        };
        if self.lookup(m).is_some() {
            return Ok(None);
        }
        let Some(Item::Module(t)) = self.scope().imports.get(m) else {
            return Ok(None);
        };
        match self.sh.scopes[*t].shares.get(field) {
            Some(Item::Module(_)) | None => self.err(format!(
                "`{m}.{field}` is not compiled natively yet: the file does not share `{field}`"
            )),
            Some(item) => Ok(Some(*item)),
        }
    }

    fn read(&mut self, name: &str) -> Result<Expr, CompileError> {
        match self.lookup(name) {
            Some(Binding::Place(p, _)) => Ok(self.mk(K::Read(p))),
            // A function's locals are captured by value when the lambda is
            // made; one that may still change is not compiled yet.
            Some(Binding::Outer(true)) => self.err(format!(
                "a lambda capturing the `let mut` variable `{name}` is not compiled natively yet"
            )),
            Some(Binding::Unbound) => self.err(format!(
                "a lambda reading `{name}`, the `let` it is being bound to, is not compiled natively yet"
            )),
            Some(Binding::Outer(false)) => {
                let v = self.hidden(name);
                self.captured.push((name.to_string(), v));
                Ok(self.mk(K::Read(Place::Local(v))))
            }
            None => {
                if !self.is_main && matches!(self.global_named(name), Some(None)) {
                    return self.err(format!(
                        "`{name}` is bound more than once at the top level; a function reading it is not compiled natively yet"
                    ));
                }
                if let Some((en, v)) = self.sh.types.variant(name) {
                    if self.sh.types.enums[en].variants[v].1.is_empty() {
                        return Ok(self.mk(K::Variant(en, v, Vec::new())));
                    }
                    return self.err(format!("the variant `{name}` used as a value (a constructor) is not compiled natively yet"));
                }
                if let Some(f) = self.fn_named(name) {
                    return Ok(self.mk(K::Lambda(f, Vec::new())));
                }
                if let Some(Item::Module(_)) = self.scope().imports.get(name) {
                    return self.err(format!("the module `{name}` used as a value is not compiled natively yet"));
                }
                if builtin_of(name).is_some() {
                    return self.err(format!("`{name}` used as a value: functions as values are not compiled natively yet"));
                }
                self.err(format!("undefined variable `{name}`"))
            }
        }
    }

    fn let_value(&mut self, d: &ast::LetDecl) -> Result<Expr, CompileError> {
        let Some(v) = &d.value else {
            return self.err("a `let` without a value is not compiled natively yet");
        };
        let value = self.expr(v, true)?;
        Ok(match &d.type_annotation {
            Some(t) => {
                let decl = decl_of(t, self.line, self.sh.types)?;
                let name = match &d.pattern {
                    ast::Pattern::Identifier(n) => n.clone(),
                    _ => String::new(),
                };
                self.mk(K::Check(Box::new(value), decl, std::sync::Arc::new(name)))
            }
            None => value,
        })
    }

    fn stmt(&mut self, st: &Statement, used: bool) -> Result<Expr, CompileError> {
        match st {
            Statement::Located { line, column, stmt } => {
                // what follows in the enclosing statement is placed there
                let outer = std::mem::replace(&mut self.line, place(*line + self.base, *column));
                let st = self.stmt(stmt, used);
                self.line = outer;
                st
            }
            Statement::Expression(e) => self.expr(e, used),
            Statement::LetDecl(d) => {
                let name = match &d.pattern {
                    Pattern::Identifier(n) => Some(n.clone()),
                    _ => None,
                };
                if let Some(n) = &name {
                    self.binding.push(n.clone());
                }
                let value = self.let_value(d);
                if name.is_some() {
                    self.binding.pop();
                }
                let value = value?;
                match &d.pattern {
                    Pattern::Identifier(name) => {
                        self.not_a_variant(name)?;
                        let v = self.declare(name, d.mutable);
                        Ok(self.mk(K::Store(Place::Local(v), Box::new(value))))
                    }
                    Pattern::Wildcard => Ok(value),
                    // `let (a, b) = t`: a match of one arm whose names
                    // stay bound after it; no match is olang's failure.
                    pattern => {
                        if d.mutable {
                            return self
                                .err("a destructuring `let mut` is not compiled natively yet");
                        }
                        let var = self.hidden("__let");
                        let pat = self.pattern(pattern)?;
                        let body = self.mk(K::Unit);
                        Ok(self.mk(K::Match {
                            var,
                            value: Box::new(value),
                            arms: vec![Arm {
                                pat,
                                guard: None,
                                body,
                            }],
                            valued: false,
                        }))
                    }
                }
            }
            Statement::FunctionDecl(f) => self.err(format!(
                "the nested function `{}` is not compiled natively yet",
                f.name
            )),
            other => self.err(format!(
                "this statement ({}) is not compiled natively yet",
                stmt_name(other)
            )),
        }
    }

    fn assign(&mut self, target: &str, value: &AExpr) -> Result<Expr, CompileError> {
        let place = match self.lookup(target) {
            Some(Binding::Place(p, true)) => p,
            Some(Binding::Place(_, false)) => {
                return self.err(format!(
                    "cannot assign to `{target}`: it is not declared `let mut`"
                ));
            }
            Some(Binding::Outer(_) | Binding::Unbound) => {
                return self.err(format!(
                    "a lambda assigning the captured `{target}` is not compiled natively yet"
                ));
            }
            None => return self.read(target),
        };
        // `x = col.set(x, i, v)` and `x[i] = v` (parsed as `x =
        // __index_set(x, i, v)`): one element written in place.
        if let AExpr::Call { callee, arguments } = see_through(value) {
            let name = callee_name(callee);
            let subscript = name.as_deref() == Some(olang::parser::INDEX_SET_BUILTIN);
            if (subscript || name.as_deref() == Some("col.set"))
                && !self.shadowed_module(callee)
                && arguments.len() == 3
                && arguments
                    .iter()
                    .all(|a| matches!(a, Argument::Positional(_)))
            {
                let args: Vec<&AExpr> = arguments
                    .iter()
                    .map(|a| match a {
                        Argument::Positional(e) => e,
                        Argument::Named { value, .. } => value,
                    })
                    .collect();
                if ident_name(args[0]) == Some(target) {
                    let index = self.expr(args[1], true)?;
                    let value = self.expr(args[2], true)?;
                    return Ok(self.mk(K::ListSet {
                        place,
                        index: Box::new(index),
                        value: Box::new(value),
                        subscript,
                    }));
                }
            }
        }
        let value = self.expr(value, true)?;
        Ok(self.mk(K::Store(place, Box::new(value))))
    }

    /// `math.sqrt` where a local named `math` exists is a field read, not
    /// the module.
    fn shadowed_module(&self, callee: &AExpr) -> bool {
        if let AExpr::FieldAccess { object, .. } = see_through(callee)
            && let Some(m) = ident_name(object)
        {
            return self.lookup(m).is_some();
        }
        false
    }

    fn block(&mut self, stmts: &[Statement], used: bool) -> Result<Expr, CompileError> {
        self.scopes.push(HashMap::new());
        let mut items = Vec::with_capacity(stmts.len());
        for (i, st) in stmts.iter().enumerate() {
            let last = i + 1 == stmts.len();
            items.push(self.stmt(st, used && last)?);
        }
        self.scopes.pop();
        // A block whose last statement is a `let` has the value Unit.
        if used
            && stmts
                .last()
                .map(|s| matches!(unlocate(s, 0).1, Statement::LetDecl(_)))
                .unwrap_or(false)
        {
            items.push(self.mk(K::Unit));
        }
        Ok(self.mk(K::Block(items)))
    }

    fn args(&mut self, arguments: &[Argument]) -> Result<Vec<Expr>, CompileError> {
        let mut out = Vec::with_capacity(arguments.len());
        for a in arguments {
            match a {
                Argument::Positional(e) => out.push(self.expr(e, true)?),
                Argument::Named { name, .. } => {
                    return self.err(format!(
                        "the named argument `{name}` is not compiled natively yet"
                    ));
                }
            }
        }
        Ok(out)
    }

    fn call(
        &mut self,
        callee: &AExpr,
        arguments: &[Argument],
        pre: Option<&AExpr>,
    ) -> Result<Expr, CompileError> {
        let Some(name) = callee_name(callee) else {
            // `f(1)(2)`, `fs[0](x)`: the value a call or an index gives.
            if !matches!(
                see_through(callee),
                AExpr::Call { .. } | AExpr::Index { .. } | AExpr::Pipeline { .. }
            ) {
                return self.err("calling a computed value is not compiled natively yet");
            }
            let f = self.expr(callee, true)?;
            let mut args = Vec::new();
            if let Some(p) = pre {
                args.push(self.expr(p, true)?);
            }
            args.extend(self.args(arguments)?);
            return Ok(self.mk(K::CallValue(Box::new(f), args)));
        };
        let local = match see_through(callee) {
            AExpr::FieldAccess { .. } => self.shadowed_module(callee),
            _ => self.lookup(&name).is_some(),
        };
        if local {
            if matches!(see_through(callee), AExpr::FieldAccess { .. }) {
                return self.err(format!(
                    "calling the local `{name}` is not compiled natively yet"
                ));
            }
            // A function value held in a local.
            let f = self.read(&name)?;
            let mut args = Vec::new();
            if let Some(p) = pre {
                args.push(self.expr(p, true)?);
            }
            args.extend(self.args(arguments)?);
            return Ok(self.mk(K::CallValue(Box::new(f), args)));
        }
        // `map(a..b, (v) => body)`: a list comprehension.
        if name == "map"
            && self.fn_named("map").is_none()
            && pre.is_none()
            && arguments.len() == 2
            && let (Argument::Positional(r), Argument::Positional(f)) =
                (&arguments[0], &arguments[1])
            && let (
                AExpr::Range {
                    start,
                    end,
                    inclusive,
                },
                AExpr::Lambda {
                    parameters,
                    body,
                    return_type,
                    ..
                },
            ) = (see_through(r), see_through(f))
            && parameters.len() == 1
            && return_type.is_none()
            && parameters[0].type_annotation.is_none()
        {
            let start = self.expr(start, true)?;
            let end = self.expr(end, true)?;
            self.scopes.push(HashMap::new());
            let var = self.declare(&parameters[0].name, false);
            let saved = std::mem::replace(&mut self.loops, 0);
            let lambda = std::mem::replace(&mut self.in_lambda, true);
            let located = is_located(body);
            let body = self.expr(body, true);
            self.loops = saved;
            self.in_lambda = lambda;
            self.scopes.pop();
            let body = body?;
            return Ok(self.mk(K::MapRange {
                var,
                start: Box::new(start),
                end: Box::new(end),
                inclusive: *inclusive,
                body: Box::new(body),
                located,
            }));
        }
        // `#{ ...m, "k": v }` / `{ ...r, k: v }`, as the parser builds it:
        // an empty literal of the result's kind, then the parts in order.
        if name == olang::parser::SPREAD_BUILTIN && pre.is_none() {
            let map = match arguments.first() {
                Some(Argument::Positional(e)) => match see_through(e) {
                    AExpr::MapLiteral { entries } if entries.is_empty() => true,
                    AExpr::AnonymousObject { fields } if fields.is_empty() => false,
                    _ => return self.err("this spread is not compiled natively yet"),
                },
                _ => return self.err("this spread is not compiled natively yet"),
            };
            let parts = self.args(&arguments[1..])?;
            return Ok(self.mk(K::Spread { map, parts }));
        }
        let mut args = Vec::new();
        if let Some(p) = pre {
            args.push(self.expr(p, true)?);
        }
        args.extend(self.args(arguments)?);
        let named = match see_through(callee) {
            AExpr::FieldAccess { object, field } => match self.member(object, field)? {
                Some(Item::Fn(f)) => Some(f),
                Some(Item::Global(g)) => {
                    let f = self.mk(K::Read(Place::Global(g)));
                    return Ok(self.mk(K::CallValue(Box::new(f), args)));
                }
                _ => None,
            },
            _ => self.fn_named(&name),
        };
        if let Some(f) = named {
            let decl = self.sh.decls[f];
            let n = decl.parameters.len();
            if args.len() > n {
                return self.err(format!(
                    "`{name}` takes {n} arguments, given {}",
                    args.len()
                ));
            }
            // Missing trailing arguments take their defaults, when the
            // default is a literal (a literal means the same anywhere).
            for p in &decl.parameters[args.len()..] {
                match &p.default_value {
                    Some(d) if is_literal(d) => args.push(self.expr(d, true)?),
                    Some(_) => {
                        return self.err(format!(
                            "the default of `{}` in `{name}` is not a literal; not compiled natively yet",
                            p.name
                        ));
                    }
                    None => {
                        return self.err(format!(
                            "`{name}` takes {n} arguments, given {}",
                            args.len()
                        ));
                    }
                }
            }
            return Ok(self.mk(K::Call(f, args)));
        }
        if let Some((en, v)) = self.sh.types.variant(&name) {
            let arity = self.sh.types.enums[en].variants[v].1.len();
            if args.len() != arity || arity == 0 {
                return self.err(format!(
                    "`{name}` takes {arity} values, given {}; not compiled natively",
                    args.len()
                ));
            }
            return Ok(self.mk(K::Variant(en, v, args)));
        }
        match builtin_of(&name) {
            Some(b) => Ok(self.mk(K::Builtin(b, args))),
            None => self.err(format!("`{name}` is not compiled natively yet")),
        }
    }

    /// `for (k, v) in entries(m) { body }`, which the parser writes as a
    /// loop over a hidden variable whose body starts `let (k, v) =
    /// <hidden>`: a walk over the map's entries in its order.
    fn for_entries(
        &mut self,
        variable: &str,
        iterable: &AExpr,
        body: &AExpr,
    ) -> Result<Option<Expr>, CompileError> {
        let AExpr::Call { callee, arguments } = see_through(iterable) else {
            return Ok(None);
        };
        if ident_name(callee) != Some("entries")
            || self.lookup("entries").is_some()
            || self.fn_named("entries").is_some()
        {
            return Ok(None);
        }
        let [Argument::Positional(map)] = arguments.as_slice() else {
            return Ok(None);
        };
        let AExpr::Block(stmts) = see_through(body) else {
            return self
                .err("`for` over `entries` takes a pair of names: `for (k, v) in entries(m)`");
        };
        let names = match stmts.first().map(|s| unlocate(s, 0).1) {
            Some(Statement::LetDecl(d)) if matches!(&d.value, Some(v) if ident_name(v) == Some(variable)) => {
                match &d.pattern {
                    Pattern::Tuple(ps) if ps.len() == 2 => {
                        let mut names = Vec::new();
                        for p in ps {
                            match p {
                                Pattern::Identifier(n) if n == "_" => names.push(None),
                                Pattern::Identifier(n) => names.push(Some(n.clone())),
                                Pattern::Wildcard => names.push(None),
                                _ => {
                                    return self
                                        .err("this `for` pattern is not compiled natively yet");
                                }
                            }
                        }
                        names
                    }
                    _ => return self.err(
                        "`for` over `entries` takes a pair of names: `for (k, v) in entries(m)`",
                    ),
                }
            }
            _ => {
                return self
                    .err("`for` over `entries` takes a pair of names: `for (k, v) in entries(m)`");
            }
        };
        let map = self.expr(map, true)?;
        self.scopes.push(HashMap::new());
        let key = names[0].as_ref().map(|n| self.declare(n, false));
        let val = names[1].as_ref().map(|n| self.declare(n, false));
        self.loops += 1;
        let b = self.block(&stmts[1..], false);
        self.loops -= 1;
        self.scopes.pop();
        let body = b?;
        Ok(Some(self.mk(K::ForMap {
            key,
            val,
            map: Box::new(map),
            body: Box::new(body),
        })))
    }

    fn expr(&mut self, e: &AExpr, used: bool) -> Result<Expr, CompileError> {
        Ok(match e {
            AExpr::At { expr, .. } => return self.expr(expr, used),
            AExpr::Integer(n) => self.mk(K::Int(*n)),
            AExpr::Float(f) => self.mk(K::Float(*f)),
            AExpr::Boolean(b) => self.mk(K::Bool(*b)),
            AExpr::String(s) | AExpr::RawString(s) => self.mk(K::Str(s.clone())),
            AExpr::Identifier(name) | AExpr::LocalRef { name, .. } => self.read(name)?,
            AExpr::Assignment { target, value } => self.assign(target, value)?,
            AExpr::LocalAssign { name, value, .. } => self.assign(name, value)?,
            AExpr::Call { callee, arguments } => self.call(callee, arguments, None)?,
            AExpr::Pipeline { left, right } => match see_through(right) {
                AExpr::Call { callee, arguments } => self.call(callee, arguments, Some(left))?,
                other => self.call(other, &[], Some(left))?,
            },
            AExpr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond = self.expr(condition, true)?;
                let then = self.expr(then_branch, used)?;
                let els = match else_branch {
                    Some(e) => Some(Box::new(self.expr(e, used)?)),
                    None => None,
                };
                self.mk(K::If {
                    cond: Box::new(cond),
                    then: Box::new(then),
                    els,
                    valued: used,
                })
            }
            AExpr::Block(stmts) => self.block(stmts, used)?,
            AExpr::BinaryOp { left, op, right } => {
                let l = self.expr(left, true)?;
                let r = self.expr(right, true)?;
                let op = match op {
                    BinaryOp::Coalesce => {
                        // `a ?? b ?? c` as `a ?? (b ?? c)`, the same value:
                        // each operand but the last is then the left of a
                        // `??`, where an index may be outside its list
                        let (mut l, mut r) = (l, r);
                        while let K::Coalesce(first, then) = l.kind {
                            r = self.mk(K::Coalesce(then, Box::new(r)));
                            l = *first;
                        }
                        return Ok(self.mk(K::Coalesce(Box::new(l), Box::new(r))));
                    }
                    BinaryOp::And => return Ok(self.mk(K::And(Box::new(l), Box::new(r)))),
                    BinaryOp::Or => return Ok(self.mk(K::Or(Box::new(l), Box::new(r)))),
                    BinaryOp::Add => Op::Add,
                    BinaryOp::Subtract => Op::Sub,
                    BinaryOp::Multiply => Op::Mul,
                    BinaryOp::Divide => Op::Div,
                    BinaryOp::Modulo => Op::Mod,
                    BinaryOp::Equal => Op::Eq,
                    BinaryOp::NotEqual => Op::Ne,
                    BinaryOp::LessThan => Op::Lt,
                    BinaryOp::LessThanEqual => Op::Le,
                    BinaryOp::GreaterThan => Op::Gt,
                    BinaryOp::GreaterThanEqual => Op::Ge,
                    other => {
                        return self.err(format!(
                            "the operator `{}` is not compiled natively yet",
                            other.symbol()
                        ));
                    }
                };
                self.mk(K::Bin(op, Box::new(l), Box::new(r)))
            }
            AExpr::UnaryOp { op, operand } => {
                let v = self.expr(operand, true)?;
                match (op, v.kind) {
                    (UnaryOp::Negate, K::Int(n)) if n != i64::MIN => self.mk(K::Int(-n)),
                    (UnaryOp::Negate, K::Float(f)) => self.mk(K::Float(-f)),
                    (op, kind) => {
                        let v = Expr { kind, ..v };
                        match op {
                            UnaryOp::Negate => self.mk(K::Neg(Box::new(v))),
                            UnaryOp::Not => self.mk(K::Not(Box::new(v))),
                        }
                    }
                }
            }
            AExpr::ForLoop {
                variable,
                iterable,
                body,
            } => {
                if let Some(e) = self.for_entries(variable, iterable, body)? {
                    return Ok(e);
                }
                let range = match see_through(iterable) {
                    AExpr::Range {
                        start,
                        end,
                        inclusive,
                    } => Some((self.expr(start, true)?, self.expr(end, true)?, *inclusive)),
                    _ => None,
                };
                let list = match range {
                    Some(_) => None,
                    None => Some(self.expr(iterable, true)?),
                };
                self.scopes.push(HashMap::new());
                let var = self.declare(variable, false);
                self.loops += 1;
                let b = self.expr(body, false);
                self.loops -= 1;
                self.scopes.pop();
                let body = Box::new(b?);
                match (range, list) {
                    (Some((start, end, inclusive)), _) => self.mk(K::ForRange {
                        var,
                        start: Box::new(start),
                        end: Box::new(end),
                        inclusive,
                        body,
                    }),
                    (None, Some(list)) => self.mk(K::ForList {
                        var,
                        list: Box::new(list),
                        body,
                    }),
                    (None, None) => unreachable!(),
                }
            }
            AExpr::WhileLoop { condition, body } => {
                let c = self.expr(condition, true)?;
                self.loops += 1;
                let b = self.expr(body, false);
                self.loops -= 1;
                self.mk(K::While(Box::new(c), Box::new(b?)))
            }
            AExpr::Loop { body } => {
                self.loops += 1;
                let b = self.expr(body, false);
                self.loops -= 1;
                self.mk(K::Loop(Box::new(b?)))
            }
            AExpr::Break(None) if self.loops > 0 => self.mk(K::Break),
            AExpr::Continue if self.loops > 0 => self.mk(K::Continue),
            AExpr::Break(Some(_)) => {
                return self.err("`break` with a value is not compiled natively yet");
            }
            AExpr::Break(None) | AExpr::Continue => {
                return self.err("`break` or `continue` outside a loop");
            }
            AExpr::Return(v) => {
                if self.is_main || self.in_lambda {
                    return self.err("`return` here (at the top level or in a lambda) is not compiled natively yet");
                }
                let v = match v {
                    Some(v) => Some(Box::new(self.expr(v, true)?)),
                    None => None,
                };
                self.mk(K::Return(v))
            }
            AExpr::Index { object, index } => {
                let o = self.expr(object, true)?;
                let i = self.expr(index, true)?;
                self.mk(K::Index(Box::new(o), Box::new(i)))
            }
            AExpr::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items.iter() {
                    if matches!(it, AExpr::Spread(_)) {
                        return self.err("a spread in a list is not compiled natively yet");
                    }
                    out.push(self.expr(it, true)?);
                }
                self.mk(K::List(out))
            }
            AExpr::Lambda {
                parameters,
                body,
                return_type,
                ..
            } => self.lambda(parameters, body, return_type.as_ref())?,
            AExpr::Tuple(items) if items.is_empty() => self.mk(K::Unit),
            AExpr::Tuple(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items.iter() {
                    if matches!(it, AExpr::Spread(_)) {
                        return self.err("a spread in a tuple is not compiled natively yet");
                    }
                    out.push(self.expr(it, true)?);
                }
                self.mk(K::Tuple(out))
            }
            AExpr::ResultOk(v) => {
                let v = self.expr(v, true)?;
                self.mk(K::Ok(Box::new(v)))
            }
            AExpr::ResultErr(v) => {
                let v = self.expr(v, true)?;
                self.mk(K::Err(Box::new(v)))
            }
            AExpr::Try(v) => {
                if self.in_lambda {
                    return self.err("`?` in a lambda is not compiled natively yet");
                }
                let v = self.expr(v, true)?;
                self.mk(K::Try(Box::new(v)))
            }
            AExpr::StructLiteral(lit) => self.struct_literal(lit)?,
            AExpr::Match { value, arms } => {
                let v = self.expr(value, true)?;
                let var = self.hidden("__match");
                let mut out = Vec::with_capacity(arms.len());
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    let r = self.arm(arm, used);
                    self.scopes.pop();
                    out.push(r?);
                }
                self.mk(K::Match {
                    var,
                    value: Box::new(v),
                    arms: out,
                    valued: used,
                })
            }
            AExpr::MapLiteral { entries } => {
                let mut out = Vec::with_capacity(entries.len());
                for en in entries {
                    let k = self.expr(&en.key, true)?;
                    let v = self.expr(&en.value, true)?;
                    out.push((k, v));
                }
                self.mk(K::Map(out))
            }
            AExpr::AnonymousObject { fields } => {
                let mut out: Vec<(String, Expr)> = Vec::with_capacity(fields.len());
                for f in fields {
                    if !is_identifier(&f.name) {
                        return self.err(format!(
                            "the record key {:?} is not a name; not compiled natively yet",
                            f.name
                        ));
                    }
                    if out.iter().any(|(n, _)| *n == f.name) {
                        return self.err(format!(
                            "the field `{}` is written twice in this record; not compiled natively yet",
                            f.name
                        ));
                    }
                    let v = self.expr(&f.value, true)?;
                    out.push((f.name.clone(), v));
                }
                self.mk(K::Rec(out))
            }
            AExpr::AssertEq {
                actual,
                expected,
                message,
            }
            | AExpr::AssertNe {
                actual,
                expected,
                message,
            } => {
                let kind = if matches!(see_through(e), AExpr::AssertEq { .. }) {
                    ASSERT_EQ
                } else {
                    ASSERT_NE
                };
                let op = if kind == ASSERT_EQ { Op::Eq } else { Op::Ne };
                self.assertion(
                    kind,
                    &[&**actual, &**expected],
                    message.as_deref(),
                    |cx, vs| {
                        let (a, b) = (
                            cx.mk(K::Read(Place::Local(vs[0]))),
                            cx.mk(K::Read(Place::Local(vs[1]))),
                        );
                        // fails where the values are not equal (equal, for `assert_ne`)
                        let holds = cx.mk(K::Bin(op, Box::new(a), Box::new(b)));
                        cx.mk(K::Not(Box::new(holds)))
                    },
                )?
            }
            AExpr::Assert {
                condition: x,
                message,
            }
            | AExpr::AssertTrue {
                expression: x,
                message,
            }
            | AExpr::AssertFalse {
                expression: x,
                message,
            } => {
                let kind = match see_through(e) {
                    AExpr::Assert { .. } => ASSERT,
                    AExpr::AssertTrue { .. } => ASSERT_TRUE,
                    _ => ASSERT_FALSE,
                };
                self.assertion(kind, &[&**x], message.as_deref(), |cx, vs| {
                    let c = cx.mk(K::Read(Place::Local(vs[0])));
                    if kind == ASSERT_FALSE {
                        c
                    } else {
                        cx.mk(K::Not(Box::new(c)))
                    }
                })?
            }
            AExpr::FieldAccess { object, field } => {
                match self.member(object, field)? {
                    Some(Item::Fn(f)) => return Ok(self.mk(K::Lambda(f, Vec::new()))),
                    Some(Item::Global(g)) => return Ok(self.mk(K::Read(Place::Global(g)))),
                    _ => {}
                }
                if let Some(m) = ident_name(object)
                    && self.lookup(m).is_none()
                {
                    if m == "math"
                        && let Some(f) = crate::ir::math_constant(field)
                    {
                        return Ok(self.mk(K::Float(f)));
                    }
                    return self.err(format!("`{m}.{field}` is not compiled natively yet"));
                }
                let o = self.expr(object, true)?;
                self.mk(K::Field(Box::new(o), field.clone()))
            }
            AExpr::TemplateString { parts } => {
                let mut out = Vec::with_capacity(parts.len());
                for p in parts {
                    out.push(match p {
                        TemplatePart::Literal(s) => TPart::Lit(s.clone()),
                        TemplatePart::Interpolation(e) => TPart::Val(self.expr(e, true)?),
                    });
                }
                self.mk(K::Template(out))
            }
            other => return self.err(format!("{} is not compiled natively yet", expr_name(other))),
        })
    }
}

impl FnCx<'_> {
    /// An assertion: its values kept in hidden locals, then, where `fails`
    /// says it failed, olang's error (`Builtin::AssertFail`). Its value is
    /// `()`.
    fn assertion(
        &mut self,
        kind: u8,
        values: &[&AExpr],
        message: Option<&str>,
        fails: impl FnOnce(&mut Self, &[VarId]) -> Expr,
    ) -> Result<Expr, CompileError> {
        let mut items = Vec::new();
        let mut vars = Vec::new();
        for v in values {
            let x = self.expr(v, true)?;
            let var = self.hidden("__assert");
            items.push(self.mk(K::Store(Place::Local(var), Box::new(x))));
            vars.push(var);
        }
        let cond = fails(self, &vars);
        let mut args: Vec<Expr> = vars
            .iter()
            .map(|&v| self.mk(K::Read(Place::Local(v))))
            .collect();
        if let Some(m) = message {
            args.push(self.mk(K::Str(std::sync::Arc::new(m.to_string()))));
        }
        let fail = self.mk(K::Builtin(Builtin::AssertFail(kind), args));
        items.push(self.mk(K::If {
            cond: Box::new(cond),
            then: Box::new(fail),
            els: None,
            valued: false,
        }));
        items.push(self.mk(K::Unit));
        Ok(self.mk(K::Block(items)))
    }

    /// A local or top-level binding may not take an enum variant's name:
    /// olang would match the variant there instead of binding.
    fn not_a_variant(&self, name: &str) -> Result<(), CompileError> {
        if self.sh.types.variant(name).is_some() {
            return self.err(format!(
                "binding the enum variant's name `{name}` is not compiled natively yet"
            ));
        }
        Ok(())
    }

    /// A lambda: a function of its own whose first parameters are the
    /// locals it reads from the code around it, captured where it is made.
    /// Top-level bindings are read where they are, as a function reads
    /// them.
    fn lambda(
        &mut self,
        parameters: &[ast::Parameter],
        body: &AExpr,
        return_type: Option<&ast::TypeAnnotation>,
    ) -> Result<Expr, CompileError> {
        let mut outer: HashMap<String, bool> = self.outer.clone();
        for (n, _) in &self.captured {
            outer.insert(n.clone(), false);
        }
        for scope in &self.scopes {
            for (n, b) in scope {
                match b {
                    Binding::Place(Place::Local(_), m) => {
                        outer.insert(n.clone(), *m);
                    }
                    Binding::Place(Place::Global(_), _) => {
                        outer.remove(n);
                    }
                    Binding::Outer(m) => {
                        outer.insert(n.clone(), *m);
                    }
                    Binding::Unbound => {}
                }
            }
        }
        let mut unbound: HashSet<String> = self
            .unbound
            .iter()
            .filter(|n| !self.scopes.iter().any(|s| s.contains_key(*n)))
            .cloned()
            .collect();
        unbound.extend(self.binding.iter().cloned());
        let mut cx = FnCx::new(self.sh, false, self.line, self.module, self.base);
        cx.outer = outer;
        cx.unbound = unbound;
        // `return` and `?` inside a lambda are refused, as in the inlined
        // `map(a..b, ...)` body.
        cx.in_lambda = true;
        let mut params = Vec::new();
        let mut param_decls = Vec::new();
        for p in parameters {
            if p.default_value.is_some() {
                return self.err("a lambda with a default parameter is not compiled natively yet");
            }
            if params.iter().any(|&v: &VarId| cx.vars[v] == p.name) {
                return self.err(format!("parameter `{}` appears twice", p.name));
            }
            params.push(cx.declare(&p.name, false));
            param_decls.push(match &p.type_annotation {
                Some(t) => Some(decl_of(t, self.line, self.sh.types)?),
                None => None,
            });
        }
        let ret_decl = match return_type {
            Some(t) => Some(decl_of(t, self.line, self.sh.types)?),
            None => None,
        };
        let located = is_located(body);
        let body = cx.expr(body, true)?;
        let captured = std::mem::take(&mut cx.captured);
        let mut all_params: Vec<VarId> = captured.iter().map(|(_, v)| *v).collect();
        all_params.extend(params);
        let mut all_decls: Vec<Option<Decl>> = vec![None; captured.len()];
        all_decls.extend(param_decls);
        let id = {
            let mut lambdas = self.sh.lambdas.borrow_mut();
            lambdas.push(Func {
                name: "lambda".into(),
                params: all_params,
                param_decls: all_decls,
                ret_decl,
                vars: cx.vars,
                body,
                n_exprs: cx.next_expr,
                line: self.line,
                located,
                file: self.module,
            });
            self.sh.decls.len() + lambdas.len() - 1
        };
        let mut caps = Vec::with_capacity(captured.len());
        for (n, _) in &captured {
            caps.push(self.read(n)?);
        }
        Ok(self.mk(K::Lambda(id, caps)))
    }

    fn struct_literal(&mut self, lit: &ast::StructLiteral) -> Result<Expr, CompileError> {
        let Some(id) = self.sh.types.strukt(&lit.type_name) else {
            return self.err(format!(
                "`{}` is not a declared struct; not compiled natively yet",
                lit.type_name
            ));
        };
        let decl = &self.sh.types.structs[id];
        let mut slots: Vec<usize> = Vec::new();
        for f in &lit.fields {
            match decl.fields.iter().position(|(n, _)| *n == f.name) {
                Some(i) if !slots.contains(&i) => slots.push(i),
                _ => {
                    return self.err(format!(
                        "the field `{}` in this `{}` literal is not compiled natively",
                        f.name, lit.type_name
                    ));
                }
            }
        }
        if slots.len() != decl.fields.len() {
            return self.err(format!(
                "this `{}` literal misses a field; not compiled natively",
                lit.type_name
            ));
        }
        let mut vals = Vec::with_capacity(slots.len());
        for (f, slot) in lit.fields.iter().zip(slots) {
            let v = self.expr(&f.value, true)?;
            vals.push((slot, v));
        }
        Ok(self.mk(K::Struct(id, vals)))
    }

    fn arm(&mut self, arm: &ast::MatchArm, used: bool) -> Result<Arm, CompileError> {
        let (pattern, inner_guard) = match &arm.pattern {
            Pattern::Guarded { pattern, guard } => (&**pattern, Some(&**guard)),
            p => (p, None),
        };
        let pat = self.pattern(pattern)?;
        let guard = match (inner_guard, &arm.guard) {
            (Some(_), Some(_)) => {
                return self.err("a pattern with two guards is not compiled natively yet");
            }
            (Some(g), None) => Some(self.expr(g, true)?),
            (None, Some(g)) => Some(self.expr(g, true)?),
            (None, None) => None,
        };
        let body = self.expr(&arm.expression, used)?;
        Ok(Arm { pat, guard, body })
    }

    /// A pattern, its names declared in the current scope.
    fn pattern(&mut self, p: &Pattern) -> Result<Pat, CompileError> {
        use olang::ast::Value;
        Ok(match p {
            Pattern::Wildcard => Pat::Wild,
            Pattern::Identifier(n) if n == "_" => Pat::Wild,
            Pattern::Identifier(n) => match self.sh.types.variant(n) {
                Some((en, v)) if self.sh.types.enums[en].variants[v].1.is_empty() => {
                    Pat::Variant(en, v, Vec::new())
                }
                Some(_) => {
                    return self.err(format!("the pattern `{n}` names a variant with a payload; not compiled natively yet"));
                }
                None => Pat::Bind(self.declare(n, false)),
            },
            Pattern::Literal(Value::Integer(n)) => Pat::Int(*n),
            Pattern::Literal(Value::Boolean(b)) => Pat::Bool(*b),
            Pattern::Literal(Value::String(s)) => Pat::Str(s.clone()),
            Pattern::Literal(Value::Unit) => Pat::Unit,
            Pattern::Tuple(ps) if ps.is_empty() => Pat::Unit,
            Pattern::Tuple(ps) => Pat::Tuple(self.patterns(ps)?),
            Pattern::List { patterns, rest } => {
                let items = self.patterns(patterns)?;
                let rest = match rest {
                    None => None,
                    Some(n) if n.is_empty() || n == "_" => Some(None),
                    Some(n) => Some(Some(self.declare(n, false))),
                };
                Pat::List { items, rest }
            }
            Pattern::Ok(p) => Pat::Ok(Box::new(self.pattern(p)?)),
            Pattern::Err(p) => Pat::Err(Box::new(self.pattern(p)?)),
            Pattern::EnumVariant {
                variant_name,
                patterns,
            } => {
                let Some((en, v)) = self.sh.types.variant(variant_name) else {
                    return self.err(format!(
                        "`{variant_name}` is not a declared variant; not compiled natively yet"
                    ));
                };
                Pat::Variant(en, v, self.patterns(patterns)?)
            }
            Pattern::Struct { field_patterns, .. }
            | Pattern::AnonymousStruct { field_patterns } => {
                let mut out = Vec::with_capacity(field_patterns.len());
                for (n, fp) in field_patterns {
                    out.push((n.clone(), self.pattern(fp)?));
                }
                Pat::Fields(out)
            }
            Pattern::Range {
                start,
                end,
                inclusive,
            } => match (&**start, &**end) {
                (Pattern::Literal(Value::Integer(lo)), Pattern::Literal(Value::Integer(hi))) => {
                    Pat::Range {
                        lo: *lo,
                        hi: *hi,
                        inclusive: *inclusive,
                    }
                }
                _ => return self.err("this range pattern is not compiled natively yet"),
            },
            Pattern::Or { alternatives } => {
                let before = self.vars.len();
                let alts = self.patterns(alternatives)?;
                if self.vars.len() != before {
                    return self
                        .err("an `|` pattern that binds names is not compiled natively yet");
                }
                Pat::Or(alts)
            }
            _ => return self.err("this pattern is not compiled natively yet"),
        })
    }

    fn patterns(&mut self, ps: &[Pattern]) -> Result<Vec<Pat>, CompileError> {
        ps.iter().map(|p| self.pattern(p)).collect()
    }
}

fn see_through(e: &AExpr) -> &AExpr {
    match e {
        AExpr::At { expr, .. } => see_through(expr),
        other => other,
    }
}

fn ident_name(e: &AExpr) -> Option<&str> {
    match see_through(e) {
        AExpr::Identifier(n) | AExpr::LocalRef { name: n, .. } => Some(n),
        _ => None,
    }
}

/// `f` or `module.f`, as the name the builtins are listed under.
fn callee_name(e: &AExpr) -> Option<String> {
    match see_through(e) {
        AExpr::Identifier(n) | AExpr::LocalRef { name: n, .. } => Some(n.clone()),
        AExpr::FieldAccess { object, field } => ident_name(object).map(|m| format!("{m}.{field}")),
        _ => None,
    }
}

/// A record key olang prints bare (`{ a: 1 }`); any other key makes the
/// record print as a map.
fn is_identifier(k: &str) -> bool {
    k.chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && k.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn is_literal(e: &AExpr) -> bool {
    match see_through(e) {
        AExpr::Integer(_)
        | AExpr::Float(_)
        | AExpr::Boolean(_)
        | AExpr::String(_)
        | AExpr::RawString(_) => true,
        AExpr::UnaryOp {
            op: UnaryOp::Negate,
            operand,
        } => matches!(see_through(operand), AExpr::Integer(_) | AExpr::Float(_)),
        _ => false,
    }
}

fn stmt_name(s: &Statement) -> &'static str {
    match s {
        Statement::TypeDecl(_) => "a type declaration",
        Statement::ErrorTypeDecl(_) => "an error type",
        Statement::ShareDecl(_) => "`share`",
        Statement::UseDecl(_) => "`use`",
        Statement::TestDecl(_) => "a test",
        Statement::TraitDecl(_) => "a trait",
        Statement::ImplDecl(_) => "an `impl`",
        Statement::MetaFnDecl { .. } => "a `meta fn`",
        Statement::DecoratedDecl { .. } => "a decorated declaration",
        _ => "this statement",
    }
}

fn expr_name(e: &AExpr) -> &'static str {
    match e {
        AExpr::Tuple(_) => "a tuple",
        AExpr::Lambda { .. } => "a lambda",
        AExpr::Match { .. } => "`match`",
        AExpr::Range { .. } => "a range outside `for` or `map`",
        AExpr::StructLiteral(_) => "a struct literal",
        AExpr::AnonymousObject { .. } => "an anonymous record",
        AExpr::MapLiteral { .. } => "a map literal",
        AExpr::FieldAccess { .. } => "a field read",
        AExpr::ResultOk(_) | AExpr::ResultErr(_) => "a Result",
        AExpr::Try(_) => "`?`",
        AExpr::ParForLoop { .. } => "`par for`",
        AExpr::Spawn(_) => "`spawn`",
        AExpr::BitwiseOp { .. } => "a bitwise operator",
        AExpr::AssertEq { .. }
        | AExpr::AssertNe { .. }
        | AExpr::Assert { .. }
        | AExpr::AssertTrue { .. }
        | AExpr::AssertFalse { .. } => "an assertion",
        AExpr::MacroCall { .. } => "a macro call",
        _ => "this expression",
    }
}

/// A body that is a block of located statements: an error in it is placed
/// at its own statement. An expression body has none, so `olang run` puts
/// its errors at the statement that called it.
fn is_located(body: &AExpr) -> bool {
    matches!(body, AExpr::Block(sts) if sts.iter().any(|st| matches!(st, Statement::Located { .. })))
}
