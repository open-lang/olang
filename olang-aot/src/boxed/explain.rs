//! Which functions of a boxed program have typed code (island.rs), and why
//! the others have none. Read by `check` only: a build does not ask.
//!
//! A function's reason is the first that holds of: something in its body
//! that typed code does not take, a parameter whose kinds are not known,
//! what keeps its whole file boxed, and what inference found. So the reason
//! is one the function itself can do something about, when there is one.

use std::collections::HashSet;

use olang::ast::{self, Expr, FunctionDecl, Pattern, ShareDecl, Statement};

use super::{Loader, ModId, Name, islands_on, unlocate};
use crate::CompileError;
use crate::explain::{File, Function, Kind, Reason};
use crate::island;
use crate::report::line_of;

/// The program's files. `refusal` is why the typed back end did not take
/// the program whole.
pub(super) fn files(ld: &Loader, refusal: &CompileError, jobs: usize) -> Vec<File> {
    // olang's own modules are in the program too, and not the reader's
    let modules: Vec<ModId> = (0..ld.mods.len())
        .filter(|&m| !ld.mods[m].path.starts_with("__embedded__"))
        .collect();
    let alone = (modules.len() == 1).then_some(refusal);
    crate::parallel::in_order(jobs, &modules, |&m| file(ld, m, alone))
}

struct Declared<'a> {
    decl: &'a FunctionDecl,
    line: u32,
    shared: bool,
}

fn file(ld: &Loader, m: ModId, alone: Option<&CompileError>) -> File {
    let module = &ld.mods[m];
    let mut declared = Vec::new();
    let mut methods = Vec::new();
    for st in &module.statements {
        let (place, st) = unlocate(st, 0);
        let line = line_of(place);
        match st {
            Statement::FunctionDecl(decl) => declared.push(Declared {
                decl,
                line,
                shared: false,
            }),
            Statement::ShareDecl(ShareDecl::Function(decl)) => declared.push(Declared {
                decl,
                line,
                shared: true,
            }),
            Statement::ImplDecl(i) | Statement::ShareDecl(ShareDecl::Impl(i)) => {
                methods.extend(i.methods.iter().map(|f| {
                    let line = f.name_span.map_or(line, |(line, _)| line);
                    boxed(
                        format!("{}.{}", i.type_name, f.name),
                        line,
                        Reason {
                            line,
                            text: "a method is always boxed".into(),
                        },
                    )
                }))
            }
            _ => {}
        }
    }
    let early = ld
        .read_early
        .iter()
        .filter(|((of, _), _)| *of == m)
        .min_by_key(|(_, at)| **at);
    let reached = match early {
        _ if !islands_on() => Err(CompileError::at(
            0,
            "typed code is turned off (OLANG_AOT_ISLANDS=0)",
        )),
        Some(((_, name), at)) => {
            let line = module.statements.get(*at).map_or(0, |st| unlocate(st, 0).0);
            Err(CompileError::at(
                line,
                format!("the file may read `{name}` before it is bound"),
            ))
        }
        None => island::reach(&module.statements),
    };
    let source = std::fs::read_to_string(&module.path).unwrap_or_default();
    let of_file = |why: &CompileError| {
        let text = in_words(ld, m, &why.message);
        let line = if why.line == 0 {
            0
        } else {
            line_of_name(&source, why.line, source.lines().count(), &text)
        };
        Reason {
            line,
            text: if text.starts_with("the file") {
                text
            } else {
                format!("the whole file is boxed: {text}")
            },
        }
    };
    let boxed_because = match (&reached, alone) {
        (_, Some(refusal)) if !reached.as_ref().is_ok_and(|r| !r.typed.is_empty()) => {
            Some(of_file(refusal))
        }
        (Err(why), _) => Some(of_file(why)),
        _ => None,
    };
    let stand_ins = stand_ins(&module.statements);
    let starts: Vec<u32> = declared.iter().map(|f| f.line).collect();
    let mut functions: Vec<Function> = declared
        .iter()
        .map(|f| {
            let name = f.decl.name.clone();
            if reached.as_ref().is_ok_and(|r| r.typed.contains(&name)) {
                return Function {
                    name,
                    line: f.line,
                    kind: Kind::Typed,
                    reason: None,
                };
            }
            let because = |why: CompileError| {
                let text = in_words(ld, m, &why.message);
                let from = if why.line == 0 { f.line } else { why.line };
                let end = starts
                    .iter()
                    .find(|start| **start > f.line)
                    .map_or(source.lines().count(), |next| *next as usize - 1);
                Reason {
                    line: line_of_name(&source, from, end, &text),
                    text,
                }
            };
            let reason = own_obstacle(&stand_ins, f)
                .map(because)
                .or_else(|| {
                    // a program in one file gets its kinds from its calls
                    let unknown = island::entry_kinds(f.decl)
                        .err()
                        .filter(|_| f.shared && alone.is_none())?;
                    Some(Reason {
                        line: f.line,
                        text: unknown,
                    })
                })
                .or_else(|| boxed_because.clone())
                .or_else(|| {
                    reached
                        .as_ref()
                        .ok()?
                        .refused
                        .get(&name)
                        .cloned()
                        .map(because)
                })
                .unwrap_or_else(|| Reason {
                    line: f.line,
                    text: "it is not shared, and no typed function calls it".into(),
                });
            boxed(
                name,
                f.line,
                Reason {
                    line: if reason.line == 0 {
                        f.line
                    } else {
                        reason.line
                    },
                    ..reason
                },
            )
        })
        .chain(methods)
        .collect();
    functions.sort_by_key(|f| f.line);
    File {
        path: module.path.clone(),
        shown: module.display.clone(),
        boxed_because,
        functions,
    }
}

/// A refusal has the line its statement starts on. When it opens with a
/// name, the line that has the name: the first one from there to `end`.
fn line_of_name(source: &str, from: u32, end: usize, text: &str) -> u32 {
    let Some((name, _)) = text.strip_prefix('`').and_then(|rest| rest.split_once('`')) else {
        return from;
    };
    let name = name.rsplit('.').next().unwrap_or(name);
    let has_name = |line: &str| {
        let code = line.split("//").next().unwrap_or(line);
        code.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == name)
    };
    let mut lines = source.lines().enumerate().take(end).skip(from as usize - 1);
    lines
        .find(|(_, line)| has_name(line))
        .map_or(from, |(k, _)| k as u32 + 1)
}

fn boxed(name: String, line: u32, reason: Reason) -> Function {
    Function {
        name,
        line,
        kind: Kind::Boxed,
        reason: Some(reason),
    }
}

/// The file's top level with nothing in it that typed code refuses: its
/// types, where it takes them, and its names, bound to anything.
fn stand_ins(statements: &[Statement]) -> Vec<Statement> {
    let mut types = Vec::new();
    let mut rest = Vec::new();
    let mut functions = HashSet::new();
    for st in statements {
        match unlocate(st, 0).1 {
            Statement::TypeDecl(t) | Statement::ShareDecl(ShareDecl::Type(t)) => {
                types.push(Statement::TypeDecl(t.clone()))
            }
            Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f))
                if functions.insert(&f.name) =>
            {
                let body = Expr::Integer(0);
                rest.push(Statement::FunctionDecl(FunctionDecl {
                    body,
                    ..island::stripped(f)
                }));
            }
            Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d))
                if matches!(d.pattern, Pattern::Identifier(_)) =>
            {
                rest.push(Statement::LetDecl(ast::LetDecl {
                    type_annotation: None,
                    value: Some(Expr::Integer(0)),
                    ..d.clone()
                }));
            }
            _ => {}
        }
    }
    if crate::lower::lower(&ast::Program {
        statements: types.clone(),
    })
    .is_ok()
    {
        types.extend(rest);
        return types;
    }
    rest
}

/// What typed code does not take in the function's own body.
fn own_obstacle(stand_ins: &[Statement], f: &Declared) -> Option<CompileError> {
    let another = |st: &&Statement| !matches!(st, Statement::FunctionDecl(other) if other.name == f.decl.name);
    let mut statements: Vec<Statement> = stand_ins.iter().filter(another).cloned().collect();
    let function = Statement::FunctionDecl(island::stripped(f.decl));
    statements.push(Statement::Located {
        line: f.line,
        column: 1,
        stmt: Box::new(function),
    });
    crate::lower::lower(&ast::Program { statements }).err()
}

/// A refusal as one function's reason. The program does compile: what is
/// refused is typed code for this.
fn in_words(ld: &Loader, m: ModId, refusal: &str) -> String {
    // the program compiles, so the name is bound: outside the function
    if let Some((name, _)) = refusal
        .strip_prefix("cannot assign to `")
        .and_then(|rest| rest.split_once('`'))
    {
        return format!(
            "it assigns to `{name}`, a top-level name, which typed code does not do yet"
        );
    }
    let unknown = refusal
        .strip_prefix("undefined variable `")
        .and_then(|rest| rest.strip_suffix('`'))
        .or_else(|| {
            refusal
                .strip_prefix('`')?
                .strip_suffix("` is not compiled natively yet")
        })
        .filter(|name| !name.contains('`'));
    let Some(name) = unknown else {
        return refusal
            .replace("not compiled natively yet", "not in typed code yet")
            .replace("not compiled natively", "not in typed code");
    };
    let first = name.split('.').next().unwrap_or(name);
    let elsewhere = match ld.mods[m].scope.get(first) {
        Some(Name::Func(f)) => ld.funcs[*f].module != m,
        Some(Name::Global(g)) => ld.global_modules.get(*g) != Some(&m),
        Some(Name::Variant(v)) => ld.variants[*v].module != m,
        Some(Name::Module(_)) => true,
        _ => false,
    };
    if elsewhere {
        format!("`{name}` is from another file, and typed code stays within one")
    } else {
        format!("`{name}` is not in typed code yet")
    }
}
