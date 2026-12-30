//! `olang check`'s class `unclosed`: a terminal, a folder watch or a
//! terminal screen that a function opens and nothing can close.
//!
//! These stay open until the program ends unless they are closed. A
//! function is reported only when its handle plainly goes nowhere: every
//! use of it is a call of its own module (`pty.read(p)`), none of them the
//! one that closes it. A handle that is returned, stored, captured or
//! passed to another function may be closed there, and is left alone. So
//! are `main` and a function that loops for good, whose handles are meant
//! to last as long as the program.

use super::check::CheckDiagnostic;
use super::keys::children;
use crate::ast::{Argument, Expr, FunctionDecl, Pattern, Program, ShareDecl, Statement};

/// What opens a handle and what closes it, by module.
const OPENERS: &[(&str, &str, &str)] = &[
    ("pty", "spawn", "close"),
    ("fs", "watch", "watch_close"),
    ("vt", "new", "free"),
];

pub fn unclosed_warnings(program: &Program) -> Vec<CheckDiagnostic> {
    let mut out = Vec::new();
    for statement in &program.statements {
        match statement.unwrapped() {
            Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                function(f, &mut out)
            }
            Statement::ImplDecl(i) => i.methods.iter().for_each(|f| function(f, &mut out)),
            _ => {}
        }
    }
    out
}

fn function(f: &FunctionDecl, out: &mut Vec<CheckDiagnostic>) {
    if f.name == "main" {
        return;
    }
    let mut opened = Vec::new();
    find_opened(&f.body, &mut opened);
    if opened.is_empty() || loops_for_good(&f.body) {
        return;
    }
    // every place a name is written, those `children` does not walk too
    let written = format!("{:?}", f.body);
    for (name, (module, open, close), (line, column)) in opened {
        let mut calls = Vec::new();
        own_calls(&f.body, module, name, &mut calls);
        let elsewhere = written.matches(&format!("{name:?}")).count() != calls.len() + 1;
        if elsewhere || calls.contains(&close) {
            continue;
        }
        out.push(CheckDiagnostic {
            line,
            column,
            message: format!(
                "`{name}` is opened with `{module}.{open}` and never closed: `{}` keeps it to \
itself, so it stays open until the program ends — call `{module}.{close}({name})` when it is done",
                f.name
            ),
            runtime: false,
            warning: true,
            scope: false,
            class: Some("unclosed"),
        });
    }
}

type Opened<'a> = (
    &'a str,
    (&'static str, &'static str, &'static str),
    (u32, u32),
);

/// Each `let NAME = <opener>(…)` in `e`, unwrapped or tried.
fn find_opened<'a>(e: &'a Expr, out: &mut Vec<Opened<'a>>) {
    if let Expr::Block(statements) = e {
        for s in statements {
            if let Statement::Located { line, column, stmt } = s
                && let Statement::LetDecl(l) = stmt.unwrapped()
                && let Pattern::Identifier(name) = &l.pattern
                && let Some(opener) = l.value.as_ref().and_then(opener)
            {
                out.push((name, opener, (*line, *column)));
            }
        }
    }
    children(e).into_iter().for_each(|c| find_opened(c, out));
}

fn opener(value: &Expr) -> Option<(&'static str, &'static str, &'static str)> {
    let call = match value {
        Expr::Try(inner) => inner,
        Expr::Call { callee, arguments } if ident(callee) == Some("unwrap") => {
            match arguments.as_slice() {
                [Argument::Positional(inner)] => inner,
                _ => return None,
            }
        }
        other => other,
    };
    let (module, function, _) = module_call(call)?;
    OPENERS
        .iter()
        .find(|(m, open, _)| *m == module && *open == function)
        .copied()
}

fn ident(e: &Expr) -> Option<&str> {
    match e {
        Expr::Identifier(n) | Expr::LocalRef { name: n, .. } => Some(n),
        _ => None,
    }
}

/// `module.function(arguments)`.
fn module_call(e: &Expr) -> Option<(&str, &str, &[Argument])> {
    let Expr::Call { callee, arguments } = e else {
        return None;
    };
    let Expr::FieldAccess { object, field } = callee.as_ref() else {
        return None;
    };
    Some((ident(object)?, field, arguments))
}

/// The functions of `module` that `e` calls on `name`.
fn own_calls<'a>(e: &'a Expr, module: &str, name: &str, out: &mut Vec<&'a str>) {
    if let Some((m, function, arguments)) = module_call(e)
        && m == module
        && let Some(Argument::Positional(first)) = arguments.first()
        && ident(first) == Some(name)
    {
        out.push(function);
    }
    children(e)
        .into_iter()
        .for_each(|c| own_calls(c, module, name, out));
}

fn loops_for_good(e: &Expr) -> bool {
    match e {
        Expr::Loop { .. } => true,
        Expr::WhileLoop { condition, .. } if matches!(condition.as_ref(), Expr::Boolean(true)) => {
            true
        }
        _ => children(e).into_iter().any(loops_for_good),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(src: &str) -> Vec<String> {
        let program = crate::Parser::new().parse(src).expect("parses");
        unclosed_warnings(&program)
            .into_iter()
            .map(|d| format!("{}: {}", d.line, d.message))
            .collect()
    }

    #[test]
    fn a_handle_nothing_closes_is_reported() {
        let d = found(
            "fn size() = {\n    let s = vt.new(3, 9)\n    vt.write(s, \"hi\")\n    vt.text(s)\n}\n\
             fn seen(dir) = {\n    let w = unwrap(fs.watch(dir))\n    fs.watch_next(w, 10)\n}\n",
        );
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(
            d[0].starts_with("2: ") && d[0].contains("vt.free(s)"),
            "{d:?}"
        );
        assert!(d[1].contains("fs.watch_close(w)"), "{d:?}");
    }

    #[test]
    fn one_that_is_closed_or_goes_elsewhere_is_not() {
        for body in [
            "let s = vt.new(3, 9)\n vt.free(s)",
            "let s = vt.new(3, 9)\n s",
            "let s = vt.new(3, 9)\n keep(s)",
            "let s = vt.new(3, 9)\n { screen: s }",
            "let s = vt.new(3, 9)\n () => vt.text(s) + show(s)",
            "let s = vt.new(3, 9)\n while true { vt.write(s, \"x\") }",
            "let p = pty.spawn([\"sh\"])\n match p { Ok(t) => pty.close(t), Err(e) => e }",
        ] {
            let src = format!("fn f() = {{\n {body}\n}}\n");
            assert_eq!(found(&src), Vec::<String>::new(), "{src}");
        }
        assert!(found("fn main() = {\n let s = vt.new(3, 9)\n vt.text(s)\n}\n").is_empty());
        assert!(found("let s = vt.new(3, 9)\nvt.text(s)\n").is_empty());
    }
}
