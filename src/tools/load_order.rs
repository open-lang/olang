//! `olang check`: a module's top-level statement that reads a `fn`
//! declared further down the file. A program's own functions are all
//! declared before it starts; a module's are declared as its statements
//! run, so loading it stops there with "Undefined variable".

use super::check::CheckDiagnostic;
use super::keys::children;
use crate::ast::{BinaryOp, Expr, Program, ShareDecl, Statement};
use std::collections::{HashMap, HashSet};

/// Only for a file that shares something: it is written to be imported.
pub fn load_order_errors(program: &Program) -> Vec<CheckDiagnostic> {
    let statements = &program.statements;
    if !statements
        .iter()
        .any(|s| matches!(s.unwrapped(), Statement::ShareDecl(_)))
    {
        return Vec::new();
    }
    // the functions still to come, and their lines
    let mut later: HashMap<&str, u32> = HashMap::new();
    for s in statements {
        if let Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) =
            s.unwrapped()
        {
            later.insert(&f.name, position(s).0);
        }
    }
    // until then these names are olang's own
    for name in crate::builtin::BuiltinFunctions::global_names() {
        later.remove(name.as_str());
    }
    later.retain(|name, _| !crate::stdlib::is_module_name(name));
    let mut out = Vec::new();
    for s in statements {
        match s.unwrapped() {
            Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                later.remove(f.name.as_str());
            }
            Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u)) => {
                for item in &u.items {
                    match item.bound_name() {
                        Some(name) => {
                            later.remove(name);
                        }
                        // what a wildcard binds is not known here
                        None => return out,
                    }
                }
                if u.items.is_empty() {
                    return out;
                }
            }
            Statement::LetDecl(l) | Statement::ShareDecl(ShareDecl::Let(l)) => {
                if let Some(value) = &l.value {
                    report(value, s, &later, &mut out);
                }
                let mut bound = HashSet::new();
                crate::resolve::pattern_names_of(&l.pattern, &mut bound);
                later.retain(|name, _| !bound.contains(*name));
            }
            Statement::Expression(e) => report(e, s, &later, &mut out),
            _ => {}
        }
    }
    out
}

fn position(s: &Statement) -> (u32, u32) {
    match s {
        Statement::Located { line, column, .. } => (*line, *column),
        _ => (0, 0),
    }
}

fn report(e: &Expr, s: &Statement, later: &HashMap<&str, u32>, out: &mut Vec<CheckDiagnostic>) {
    let Some((name, declared)) = first_read(e, later) else {
        return;
    };
    let (line, column) = position(s);
    out.push(CheckDiagnostic {
        line,
        column,
        message: format!(
            "this reads `{name}`, a function declared below it (line {declared}): a `use` of \
             this file stops here with \"Undefined variable: {name}\" — declare `{name}` above it"
        ),
        runtime: false,
        warning: false,
        scope: false,
        class: None,
    });
}

/// The first of `later` that evaluating `e` is certain to read: not what a
/// lambda, a branch, a loop's body or a block may read.
fn first_read<'a>(e: &'a Expr, later: &HashMap<&str, u32>) -> Option<(&'a str, u32)> {
    match e {
        Expr::Identifier(name) => later.get(name.as_str()).map(|line| (name.as_str(), *line)),
        Expr::Lambda { .. }
        | Expr::Block(_)
        | Expr::ForLoop { .. }
        | Expr::ParForLoop { .. }
        | Expr::WhileLoop { .. }
        | Expr::Loop { .. } => None,
        Expr::If { condition, .. } => first_read(condition, later),
        Expr::Match { value, .. } => first_read(value, later),
        Expr::BinaryOp {
            left,
            op: BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce,
            ..
        } => first_read(left, later),
        _ => children(e).into_iter().find_map(|c| first_read(c, later)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(src: &str) -> Vec<(u32, String)> {
        let program = crate::parser::Parser::new().parse(src).expect("parses");
        load_order_errors(&program)
            .into_iter()
            .map(|d| (d.line, d.message))
            .collect()
    }

    #[test]
    fn a_modules_value_that_reads_a_later_function_is_said() {
        for value in ["helper", "helper(1)", "[helper]", "#{ \"a\": helper }"] {
            let d = messages(&format!("share let v = {value}\n\nfn helper(x) = x + 1\n"));
            assert_eq!(d.len(), 1, "{value}: {d:?}");
            assert_eq!(d[0].0, 1);
            assert!(
                d[0].1.contains("`helper`") && d[0].1.contains("line 3"),
                "{d:?}"
            );
        }
        let d = messages("share fn one() = 1\nif helper(1) > 0 => println(1)\nfn helper(x) = x\n");
        assert_eq!(d.len(), 1, "{d:?}");
    }

    #[test]
    fn what_loads_is_not_said() {
        for src in [
            // read when called, not when the file loads
            "share let v = (x) => helper(x)\nfn helper(x) = x\n",
            "share fn f() = helper(1)\nfn helper(x) = x\n",
            // declared above
            "fn helper(x) = x\nshare let v = helper(1)\n",
            // a program, whose functions are all declared first
            "let v = helper(1)\nfn helper(x) = x\n",
            // a branch that may not run
            "share let v = if debug.on => helper(1) else => 0\nfn helper(x) = x\n",
            // another value of the name
            "use m { helper }\nshare let v = helper\nfn helper(x) = x\n",
            "share let v = len(\"a\")\nfn len(x) = 1\n",
            "let native = plot\nshare fn plot(x) = native.line(x)\n",
        ] {
            assert!(messages(src).is_empty(), "{src}: {:?}", messages(src));
        }
    }
}
