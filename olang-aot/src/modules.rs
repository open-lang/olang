//! The files a typed program is made of: the entry and the project files
//! its top-level `use`s name, found as `olang run` finds them.
//!
//! The typed back end compiles them as one program. Each file's lines are
//! numbered on from the files before it (its `base`), so a place in the
//! program (`report::place`) says which file it is in as well as where,
//! and the error report and the frames' names take the file from it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use olang::ast::{self, ShareDecl, Statement, UseDecl};

use crate::CompileError;
use crate::report::place;

pub struct Module {
    /// As the report names it: the entry as it was given, any other file
    /// by its whole path (as `olang run` names a module's).
    pub shown: String,
    /// As a frame names it: the path from the entry's folder
    /// (`lib/geo.ol`).
    pub display: String,
    pub path: PathBuf,
    pub source: String,
    pub program: ast::Program,
    /// The lines of the files before it.
    pub base: u32,
}

pub struct Modules {
    /// The entry first, then the others in the order they were found.
    pub mods: Vec<Module>,
    /// The module each top-level `use` names, by its file and path.
    pub uses: HashMap<(usize, Vec<String>), usize>,
}

impl Modules {
    /// A program of one file.
    pub fn single(file: &str, source: &str, program: ast::Program) -> Modules {
        Modules {
            mods: vec![Module {
                shown: file.to_string(),
                display: file.to_string(),
                path: PathBuf::from(file),
                source: source.to_string(),
                program,
                base: 0,
            }],
            uses: HashMap::new(),
        }
    }

    /// The file a place is in.
    pub fn of_place(&self, at: u32) -> usize {
        let line = crate::report::line_of(at);
        self.mods.iter().rposition(|m| m.base < line).unwrap_or(0)
    }

    /// A refusal placed in the program's lines, placed in its file's: one
    /// in a file other than the entry names the file.
    pub fn in_file(&self, e: CompileError) -> CompileError {
        if self.mods.len() < 2 || e.line == 0 {
            return e;
        }
        let m = &self.mods[self.of_place(e.line)];
        let line = e.line - m.base;
        if m.base == 0 {
            return CompileError::at(line, e.message);
        }
        CompileError::at(line, format!("in {}: {}", m.display, e.message))
    }
}

/// The top-level `use`s of a file, with their places.
pub fn top_uses(program: &ast::Program) -> Vec<(u32, &UseDecl)> {
    let mut out = Vec::new();
    let mut at = 0;
    for st in &program.statements {
        let (l, st) = unlocate(st, at);
        at = l;
        if let Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u)) = st {
            out.push((at, u));
        }
    }
    out
}

fn unlocate(st: &Statement, at: u32) -> (u32, &Statement) {
    match st {
        Statement::Located { line, column, stmt } => unlocate(stmt, place(*line, *column)),
        other => (at, other),
    }
}

/// Whether a `use` names a module of olang's own (`use math`, `use
/// std.fs`) or one it carries in itself (`use prelude`): those are the
/// boxed back end's.
fn olang_module(path: &[String]) -> Option<&str> {
    match path {
        [name]
            if olang::stdlib::is_module_name(name)
                || crate::capabilities::is_module(name)
                || olang::stdlib::embedded::source(name).is_some() =>
        {
            Some(name)
        }
        [std, name] if std == "std" => Some(name),
        _ => None,
    }
}

/// The entry and the files its `use`s lead to. `file` is the entry's path
/// as given. A program with no `use` is read without looking for files.
pub fn load(file: &str, source: &str, program: ast::Program) -> Result<Modules, CompileError> {
    if top_uses(&program).is_empty() {
        return Ok(Modules::single(file, source, program));
    }
    let entry = Path::new(file);
    let entry_abs = std::fs::canonicalize(entry).unwrap_or(entry.to_path_buf());
    let dir = entry_abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let mut resolver = olang::Interpreter::new();
    resolver.set_current_file(&entry_abs);
    resolver.add_project_dependencies(&dir);
    let mut ld = Loading {
        resolver,
        dir,
        mods: Modules::single(file, source, program),
        by_path: HashMap::from([(entry_abs.clone(), 0)]),
        open: vec![0],
    };
    ld.mods.mods[0].path = entry_abs;
    ld.follow(0)?;
    let mut base = 0;
    for m in &mut ld.mods.mods {
        m.base = base;
        base += m.source.lines().count() as u32;
    }
    Ok(ld.mods)
}

struct Loading {
    resolver: olang::Interpreter,
    dir: PathBuf,
    mods: Modules,
    by_path: HashMap<PathBuf, usize>,
    /// The files being loaded, outermost first: a `use` of one is a cycle.
    open: Vec<usize>,
}

impl Loading {
    /// Load what module `m`'s `use`s name, depth first.
    fn follow(&mut self, m: usize) -> Result<(), CompileError> {
        let uses: Vec<(u32, Vec<String>)> = top_uses(&self.mods.mods[m].program)
            .into_iter()
            .map(|(at, u)| (at, u.path.clone()))
            .collect();
        for (at, path) in uses {
            // a refusal in another file is placed at the `use` in the entry
            let at = if m == 0 { at } else { 0 };
            if let Some(name) = olang_module(&path) {
                return Err(CompileError::at(
                    at,
                    format!("`use {name}`, a module of olang's own, is not compiled natively yet"),
                ));
            }
            let dotted = path.join(".");
            self.resolver.set_current_file(&self.mods.mods[m].path);
            let found = self
                .resolver
                .resolve_use_file(&dotted)
                .map_err(|e| CompileError::at(at, format!("`use {dotted}`: {e}")))?;
            let abs = std::fs::canonicalize(&found).unwrap_or(found);
            let target = match self.by_path.get(&abs) {
                Some(&t) => {
                    if self.open.contains(&t) {
                        return Err(CompileError::at(
                            at,
                            format!(
                                "`use {dotted}` makes a cycle of files; not compiled natively yet"
                            ),
                        ));
                    }
                    t
                }
                None => {
                    let source = std::fs::read_to_string(&abs)
                        .map_err(|e| CompileError::at(at, format!("{}: {e}", abs.display())))?;
                    let program = olang::parser::Parser::new().parse(&source).map_err(|e| {
                        CompileError::at(at, format!("{}: parse error: {e}", abs.display()))
                    })?;
                    let display = abs
                        .strip_prefix(&self.dir)
                        .map(|p| p.display().to_string())
                        .unwrap_or(abs.display().to_string());
                    let t = self.mods.mods.len();
                    self.mods.mods.push(Module {
                        shown: abs.display().to_string(),
                        display,
                        path: abs.clone(),
                        source,
                        program,
                        base: 0,
                    });
                    self.by_path.insert(abs, t);
                    self.open.push(t);
                    self.follow(t)?;
                    self.open.pop();
                    t
                }
            };
            self.mods.uses.insert((m, path), target);
        }
        Ok(())
    }
}
