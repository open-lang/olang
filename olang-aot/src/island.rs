//! Typed code inside a boxed program. A module whose functions the typed
//! pipeline can compile (numbers, lists of numbers, no imports) becomes an
//! island: its own C translation unit, built with the typed back end, with
//! a C entry per exported function and parameter kinds. The boxed form of
//! each such function first offers its arguments to these entries; one
//! whose kinds match runs the typed code, and any other call runs the
//! boxed code, so behaviour never depends on which ran.
//!
//! Parameter kinds come from the function's annotations: `Int`, `Float`,
//! `Int | Float` (one entry each), `[Int]` and `[Float]`. olang checks
//! only that a list is a list; the entry checks every element.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use olang::ast::{self, Expr, FunctionDecl, ShareDecl, Statement, TypeAnnotation};

use crate::CompileError;
use crate::infer::Ty;

/// One typed entry: its C symbol and the kinds it takes.
#[derive(Debug, Clone)]
pub struct Entry {
    pub symbol: String,
    pub params: Vec<Ty>,
}

#[derive(Debug, Clone)]
pub struct Island {
    /// The translation unit.
    pub c: String,
    /// The entries of each exported function, by name.
    pub entries: Vec<(String, Vec<Entry>)>,
}

fn inner(st: &Statement) -> &Statement {
    match st {
        Statement::Located { stmt, .. } => inner(stmt),
        other => other,
    }
}

/// The kinds an annotation allows a parameter, or None when it is not
/// one an entry can take.
fn kinds(a: &TypeAnnotation) -> Option<Vec<Ty>> {
    match a {
        TypeAnnotation::Int => Some(vec![Ty::Int]),
        TypeAnnotation::Float => Some(vec![Ty::Float]),
        TypeAnnotation::List(e) => match &**e {
            TypeAnnotation::Int => Some(vec![Ty::List(Box::new(Ty::Int))]),
            TypeAnnotation::Float => Some(vec![Ty::List(Box::new(Ty::Float))]),
            _ => None,
        },
        TypeAnnotation::Generic {
            base_type,
            type_args,
        } if base_type == "List" && type_args.len() == 1 => {
            kinds(&TypeAnnotation::List(Box::new(type_args[0].clone())))
        }
        TypeAnnotation::Union { types } => {
            let mut out = Vec::new();
            for t in types {
                for k in kinds(t)? {
                    if !matches!(k, Ty::Int | Ty::Float) {
                        return None;
                    }
                    if !out.contains(&k) {
                        out.push(k);
                    }
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// Every combination of the parameters' kinds (at most `limit`).
fn combinations(per_param: &[Vec<Ty>], limit: usize) -> Option<Vec<Vec<Ty>>> {
    let mut out: Vec<Vec<Ty>> = vec![Vec::new()];
    for ks in per_param {
        let mut next = Vec::new();
        for prefix in &out {
            for k in ks {
                let mut p = prefix.clone();
                p.push(k.clone());
                next.push(p);
            }
        }
        if next.len() > limit {
            return None;
        }
        out = next;
    }
    Some(out)
}

/// A value of the kind, for a call that never runs (it only shows the
/// inference what an entry takes).
fn sample(t: &Ty) -> Expr {
    match t {
        Ty::Int => Expr::Integer(0),
        Ty::Float => Expr::Float(0.0),
        Ty::List(e) => Expr::List(vec![sample(e)].into()),
        _ => Expr::Integer(0),
    }
}

pub(crate) fn stripped(f: &FunctionDecl) -> FunctionDecl {
    let mut f = f.clone();
    for p in &mut f.parameters {
        p.type_annotation = None;
    }
    f.return_type = None;
    f
}

const SEED: &str = "__aot_island_seed";

/// The kinds each entry of a shared function takes, or why it can have
/// none.
pub(crate) fn entry_kinds(f: &FunctionDecl) -> Result<Vec<Vec<Ty>>, String> {
    if !f.type_params.is_empty() {
        return Err("a generic function is not in typed code yet".into());
    }
    let of = |p: &ast::Parameter| match &p.type_annotation {
        None => Err(format!("the parameter `{}` has no type", p.name)),
        Some(a) => kinds(a).ok_or_else(|| {
            format!(
                "the type of the parameter `{}` is not Int, Float, [Int] or [Float]",
                p.name
            )
        }),
    };
    let per = f.parameters.iter().map(of).collect::<Result<Vec<_>, _>>()?;
    combinations(&per, 4)
        .ok_or_else(|| "its parameters take more than four combinations of kinds".into())
}

/// The statements of a module that may be an island, as the typed pipeline
/// reads them, and its shared functions that can have entries.
type Members = (Vec<Statement>, Vec<(String, Vec<Vec<Ty>>)>);

/// Err names what no island has.
fn members(statements: &[Statement]) -> Result<Members, CompileError> {
    let mut program = Vec::new();
    let mut exported = Vec::new();
    for st in statements {
        let line = match st {
            Statement::Located { line, .. } => *line,
            _ => 0,
        };
        let relocate = |s: Statement| {
            if line > 0 {
                Statement::Located {
                    line,
                    column: 1,
                    stmt: Box::new(s),
                }
            } else {
                s
            }
        };
        let what = match inner(st) {
            Statement::FunctionDecl(f) => {
                program.push(relocate(Statement::FunctionDecl(stripped(f))));
                continue;
            }
            Statement::ShareDecl(ShareDecl::Function(f)) => {
                program.push(relocate(Statement::FunctionDecl(stripped(f))));
                exported.extend(entry_kinds(f).ok().map(|all| (f.name.clone(), all)));
                continue;
            }
            Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d)) => {
                let mut d = d.clone();
                d.type_annotation = None;
                program.push(relocate(Statement::LetDecl(d)));
                continue;
            }
            Statement::UseDecl(_) | Statement::ShareDecl(ShareDecl::Use(_)) => "an import",
            Statement::TypeDecl(_)
            | Statement::ShareDecl(ShareDecl::Type(_))
            | Statement::ErrorTypeDecl(_) => "a type",
            Statement::TraitDecl(_)
            | Statement::ImplDecl(_)
            | Statement::ShareDecl(ShareDecl::Trait(_) | ShareDecl::Impl(_)) => {
                "a trait or its methods"
            }
            _ => "code that runs as it loads",
        };
        let text =
            format!("the file has {what}, and only a file of functions and lets has typed code");
        return Err(CompileError::at(line, text));
    }
    Ok((program, exported))
}

/// The calls that show inference what each entry takes, of those it
/// accepts, and why it refused the others, by function. An entry whose
/// kinds the typed code cannot take (an Int written into a list of Floats)
/// is left out, and its calls stay boxed.
fn seeds_of(
    program: &[Statement],
    exported: &[(String, Vec<Vec<Ty>>)],
) -> (Vec<Seed>, Vec<(String, CompileError)>) {
    let mut seeds: Vec<Seed> = Vec::new();
    let mut refused = Vec::new();
    for (name, all) in exported {
        for kinds in all {
            let mut trial = seeds.clone();
            trial.push((name.clone(), kinds.clone()));
            match typed(program, &trial) {
                Ok(_) => seeds = trial,
                Err(e) => refused.push((name.clone(), e)),
            }
        }
    }
    (seeds, refused)
}

/// A function and the kinds one entry of it takes.
type Seed = (String, Vec<Ty>);

/// Which functions of a module have typed code, and why its shared ones
/// that could have an entry do not.
pub(crate) struct Reached {
    pub typed: HashSet<String>,
    pub refused: HashMap<String, CompileError>,
}

/// What `build` would make of a module. Err says what keeps all of it boxed.
pub(crate) fn reach(statements: &[Statement]) -> Result<Reached, CompileError> {
    let (program, exported) = members(statements)?;
    // one function that typed code does not take keeps out the others
    crate::lower::lower(&ast::Program {
        statements: program.clone(),
    })?;
    let (seeds, refused) = seeds_of(&program, &exported);
    let mut refused: HashMap<String, CompileError> = refused.into_iter().collect();
    // an entry that gives something boxed code cannot take is not made
    let mut entered = Vec::new();
    if let Ok((ir, typed)) = typed(&program, &seeds) {
        for (seed, call) in seeds.iter().zip(crate::cgen::seed_calls(&ir)) {
            let Some(&inst) = typed.insts[crate::infer::MAIN].calls.get(&call) else {
                continue;
            };
            let ret = &typed.insts[inst].ret;
            if returnable(ret) {
                entered.push(seed.clone());
            } else {
                refused.insert(
                    seed.0.clone(),
                    CompileError::at(
                        0,
                        format!("it gives a {ret}, which typed code cannot hand to boxed code"),
                    ),
                );
            }
        }
    }
    let mut reached = HashSet::new();
    if !entered.is_empty()
        && let Ok((ir, typed)) = typed(&program, &entered)
    {
        let named = typed
            .insts
            .iter()
            .filter_map(|inst| inst.func)
            .filter(|&f| f < ir.declared);
        reached.extend(named.map(|f| ir.funcs[f].name.clone()));
    }
    Ok(Reached {
        typed: reached,
        refused,
    })
}

/// The island of a module's statements, or None when the module is not
/// one. `tag` makes its symbols unique in the program.
/// With `lines`, the module's whole path, its C has olang's lines and
/// names (debug.rs).
pub fn build(
    statements: &[Statement],
    file: &str,
    tag: usize,
    lines: Option<&Path>,
) -> Option<Island> {
    let (program, exported) = members(statements).ok()?;
    let (seeds, refused) = seeds_of(&program, &exported);
    if seeds.is_empty() {
        if let Some((_, e)) = refused.last() {
            note(file, e);
        }
        return None;
    }
    let (ir, typed) = typed(&program, &seeds).ok()?;
    // the instance each seed call made, in order
    let calls = crate::cgen::seed_calls(&ir);
    if calls.len() != seeds.len() {
        return None;
    }
    let mut entries: Vec<(String, Vec<Entry>)> = Vec::new();
    let mut wrappers = Vec::new();
    for (k, ((name, kinds), call_id)) in seeds.iter().zip(&calls).enumerate() {
        let &inst = typed.insts[crate::infer::MAIN].calls.get(call_id)?;
        let ret = &typed.insts[inst].ret;
        if !returnable(ret) {
            continue;
        }
        let symbol = format!("oli{tag}_{k}");
        wrappers.push((symbol.clone(), inst, kinds.clone()));
        let entry = Entry {
            symbol,
            params: kinds.clone(),
        };
        match entries.iter_mut().find(|(n, _)| n == name) {
            Some((_, es)) => es.push(entry),
            None => entries.push((name.clone(), vec![entry])),
        }
    }
    if entries.is_empty() {
        return None;
    }
    let c = crate::cgen::emit_island(&ir, &typed, file, tag, &wrappers, lines);
    Some(Island { c, entries })
}

/// The module with these seed calls, lowered and inferred.
fn typed(
    base: &[Statement],
    seeds: &[(String, Vec<Ty>)],
) -> Result<(crate::ir::Program, crate::infer::Typed), CompileError> {
    let mut statements = base.to_vec();
    statements.push(Statement::LetDecl(ast::LetDecl {
        pattern: ast::Pattern::Identifier(SEED.into()),
        type_annotation: None,
        value: Some(Expr::Boolean(false)),
        name_span: None,
        mutable: false,
    }));
    for (name, kinds) in seeds {
        let call = Expr::Call {
            callee: Box::new(Expr::Identifier(name.clone())),
            arguments: kinds
                .iter()
                .map(|k| ast::Argument::Positional(sample(k)))
                .collect(),
        };
        statements.push(Statement::Expression(Expr::If {
            condition: Box::new(Expr::Identifier(SEED.into())),
            then_branch: Box::new(Expr::Block(vec![Statement::Expression(call)])),
            else_branch: None,
        }));
    }
    let program = ast::Program { statements };
    let ir = crate::lower::lower(&program)?;
    let typed = crate::infer::infer(&ir)?;
    Ok((ir, typed))
}

/// A result the boxed side can take back.
fn returnable(t: &Ty) -> bool {
    match t {
        Ty::Int | Ty::Float | Ty::Bool | Ty::Unit => true,
        Ty::List(e) => matches!(**e, Ty::Int | Ty::Float),
        // one of several of these, chosen when it runs
        Ty::Dyn(ms) => ms.iter().all(returnable),
        _ => false,
    }
}

fn note(file: &str, e: &CompileError) {
    if std::env::var_os("OLANG_AOT_VERBOSE").is_some() {
        eprintln!("olang-aot: {file} stays boxed: {e}");
    }
}

/// The C that offers a boxed function's arguments to its entries (`args`
/// is the C array of its argument words): a matching one's answer goes
/// to `r` and the function returns. A typed error places itself in file
/// `fid` when it names a line there.
pub fn offer(entries: &[Entry], args: &str, fid: usize) -> String {
    let mut out = String::new();
    for e in entries {
        let _ = write!(
            out,
            "{{ olv ir_ = 0; uint32_t il_ = 0; int took_ = {}({args}, &ir_, ol_depth, &il_); if (took_) {{ r = ir_; if (!r) {{ if (il_) OL_AT({fid}, il_); goto fail; }} goto done; }} }} ",
            e.symbol
        );
    }
    out
}
