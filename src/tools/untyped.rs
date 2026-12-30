//! `olang check`'s class `untyped`: a named function with a parameter or a
//! return value that has no type. Only a project whose `olang.toml` asks
//! for it (`[check] strict = true`) gets these.
//!
//! `self` needs no type, and neither do lambdas and the methods a `trait`
//! declares.

use super::check::CheckDiagnostic;
use super::keys::children;
use crate::ast::{Expr, FunctionDecl, Program, ShareDecl, Statement};

pub fn untyped_warnings(program: &Program) -> Vec<CheckDiagnostic> {
    let mut out = Vec::new();
    statements(&program.statements, &mut out);
    out
}

fn statements(list: &[Statement], out: &mut Vec<CheckDiagnostic>) {
    for s in list {
        let at = match s {
            Statement::Located { line, column, .. } => (*line, *column),
            _ => (0, 0),
        };
        match s.unwrapped() {
            Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                function(f, at, out)
            }
            Statement::ImplDecl(i) => i.methods.iter().for_each(|f| function(f, at, out)),
            Statement::TestDecl(t) => statements(&t.body, out),
            Statement::Expression(e) => expression(e, out),
            Statement::LetDecl(l) | Statement::ShareDecl(ShareDecl::Let(l)) => {
                l.value.iter().for_each(|v| expression(v, out))
            }
            _ => {}
        }
    }
}

/// The functions declared inside an expression.
fn expression(e: &Expr, out: &mut Vec<CheckDiagnostic>) {
    match e {
        Expr::Block(list) => statements(list, out),
        _ => children(e).into_iter().for_each(|c| expression(c, out)),
    }
}

fn function(f: &FunctionDecl, at: (u32, u32), out: &mut Vec<CheckDiagnostic>) {
    let bare: Vec<String> = f
        .parameters
        .iter()
        .filter(|p| p.type_annotation.is_none() && p.name != "self")
        .map(|p| format!("`{}`", p.name))
        .collect();
    let returns = f.return_type.is_none();
    if !bare.is_empty() || returns {
        let mut missing = Vec::new();
        if !bare.is_empty() {
            missing.push(format!("no type for {}", bare.join(", ")));
        }
        if returns {
            missing.push("no return type (`-> ()` when it returns nothing)".to_string());
        }
        let (line, column) = f.name_span.unwrap_or(at);
        out.push(CheckDiagnostic {
            line,
            column,
            message: format!("`{}` has {}", f.name, missing.join(", and ")),
            runtime: false,
            warning: true,
            scope: false,
            class: Some("untyped"),
        });
    }
    expression(&f.body, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(src: &str) -> Vec<String> {
        let program = crate::Parser::new().parse(src).expect("parses");
        untyped_warnings(&program)
            .into_iter()
            .map(|d| format!("{}: {}", d.line, d.message))
            .collect()
    }

    #[test]
    fn a_function_without_a_full_signature_is_named() {
        assert_eq!(
            found("fn f(a, b: Int, c) = a\n"),
            [
                "1: `f` has no type for `a`, `c`, and no return type (`-> ()` when it returns nothing)"
            ]
        );
        assert_eq!(
            found("fn f(a) -> Int = 1\n"),
            ["1: `f` has no type for `a`"]
        );
    }

    #[test]
    fn inner_functions_tests_and_methods_count() {
        let d = found(
            "fn f() -> Int = {\n    fn g(x) -> Int = 1\n    g(1)\n}\ntest \"t\" {\n    fn h(x) -> Int = 1\n    h(1)\n}\ntype P = struct { x: Int }\ntrait Show { fn show(self) }\nimpl Show for P {\n    fn show(self) = \"p\"\n}\n",
        );
        assert_eq!(d.len(), 3, "{d:?}");
        assert!(
            d[0].starts_with("2: `g`") && d[1].starts_with("6: `h`"),
            "{d:?}"
        );
        assert!(d[2].contains("`show` has no return type"), "{d:?}");
    }

    #[test]
    fn typed_functions_and_lambdas_are_not() {
        assert!(
            found("fn f(a: Int) -> Int = map([a], (x) => x)[0]\nlet g = (x) => x\n").is_empty()
        );
    }
}
