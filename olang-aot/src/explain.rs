//! What `check` says of a program: for each function, whether it is
//! compiled typed or boxed, and for a boxed one the line and the reason.
//! Who finds that out is `boxed/explain.rs`, or `of_typed` here for a
//! program the typed back end takes whole.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{CompileError, infer, ir};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Typed,
    Boxed,
    /// In a typed program, a function nothing calls: no code is made.
    Unused,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Typed => "typed",
            Kind::Boxed => "boxed",
            Kind::Unused => "unused",
        }
    }
}

/// Why something is boxed, and the line in its file that makes it so.
#[derive(Debug, Clone, PartialEq)]
pub struct Reason {
    pub line: u32,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub line: u32,
    pub kind: Kind,
    /// Of every boxed function, and of no other.
    pub reason: Option<Reason>,
}

#[derive(Debug, Clone)]
pub struct File {
    pub path: PathBuf,
    /// As errors name it: from the program's folder.
    pub shown: String,
    /// What keeps all of the file boxed, whatever its functions are.
    pub boxed_because: Option<Reason>,
    pub functions: Vec<Function>,
}

impl File {
    fn count(&self, kind: Kind) -> usize {
        self.functions.iter().filter(|f| f.kind == kind).count()
    }
}

#[derive(Debug, Clone)]
pub struct Report {
    /// The program, as it was named.
    pub program: String,
    /// The typed back end took the whole program.
    pub typed: bool,
    pub files: Vec<File>,
}

/// The functions of a program that is typed as a whole, those of its
/// file `file`, whose lines the program numbers on from `base`.
pub(crate) fn of_typed(
    program: &ir::Program,
    typed: &infer::Typed,
    file: usize,
    base: u32,
) -> Vec<Function> {
    let called: HashSet<usize> = typed.insts.iter().filter_map(|inst| inst.func).collect();
    let named = program.funcs.iter().take(program.declared).enumerate();
    let functions = named
        .filter(|(_, f)| f.file == file)
        .map(|(id, f)| Function {
            name: f.name.clone(),
            line: crate::report::line_of(f.line) - base,
            kind: if called.contains(&id) {
                Kind::Typed
            } else {
                Kind::Unused
            },
            reason: None,
        });
    functions.collect()
}

/// A reason without the names in it, so that those that differ only in a
/// name count as one.
fn general(reason: &str) -> String {
    let parts = reason.split('`').enumerate();
    parts
        .map(|(k, part)| if k % 2 == 1 { "`_`" } else { part })
        .collect()
}

/// A reason many functions have.
struct Common<'a> {
    reason: String,
    functions: usize,
    file: &'a File,
    example: &'a Function,
}

/// How many of the commonest reasons and of the files the summary shows.
const SHOWN: usize = 10;

/// A program with no more functions than this has them all in its summary.
const FEW: usize = 40;

impl Report {
    fn count(&self, kind: Kind) -> usize {
        self.files.iter().map(|f| f.count(kind)).sum()
    }

    /// The reasons, the commonest first.
    fn common(&self) -> Vec<Common<'_>> {
        let mut by_reason: HashMap<String, Common> = HashMap::new();
        for file in &self.files {
            for function in &file.functions {
                let Some(reason) = &function.reason else {
                    continue;
                };
                let reason = general(&reason.text);
                let first = Common {
                    reason: reason.clone(),
                    functions: 0,
                    file,
                    example: function,
                };
                by_reason.entry(reason).or_insert(first).functions += 1;
            }
        }
        let mut common: Vec<Common> = by_reason.into_values().collect();
        common.sort_by(|a, b| {
            b.functions
                .cmp(&a.functions)
                .then_with(|| a.reason.cmp(&b.reason))
        });
        common
    }

    /// The file `path` names: as the report shows it, or as the folder this
    /// runs in has it.
    pub fn file(&self, path: &Path) -> Option<&File> {
        let real = std::fs::canonicalize(path).ok();
        let shown = |f: &&File| Path::new(&f.shown) == path;
        self.files
            .iter()
            .find(shown)
            .or_else(|| self.files.iter().find(|f| Some(&f.path) == real.as_ref()))
    }

    /// The counts, what holds the most functions back and where they are.
    pub fn summary(&self) -> String {
        let mut out = format!("{} compiles to machine code.\n\n", self.program);
        let (typed, boxed, unused) = (
            self.count(Kind::Typed),
            self.count(Kind::Boxed),
            self.count(Kind::Unused),
        );
        let all = typed + boxed + unused;
        let _ = write!(
            out,
            "{} in {}: {typed} typed, {boxed} boxed",
            number(all, "function"),
            number(self.files.len(), "file")
        );
        out.push_str(&if unused > 0 {
            format!(", {unused} never called\n")
        } else {
            "\n".into()
        });
        if boxed == 0 {
            return out;
        }
        out.push_str("A typed function works on plain numbers, text and lists. A boxed one keeps every value as `olang run` does, and is slower.\n");
        if all <= FEW {
            for file in self.files.iter().filter(|f| !f.functions.is_empty()) {
                out.push('\n');
                out.push_str(&file.listing());
            }
            return out;
        }
        let common = self.common();
        out.push_str("\nWhy functions are boxed:\n");
        for c in common.iter().take(SHOWN) {
            let reason = c
                .example
                .reason
                .as_ref()
                .expect("a reason's example has it");
            let _ = writeln!(out, "  {:>6}  {}", c.functions, c.reason);
            let _ = writeln!(
                out,
                "          such as {} at {}:{}",
                c.example.name, c.file.shown, reason.line
            );
        }
        if common.len() > SHOWN {
            let rest: usize = common[SHOWN..].iter().map(|c| c.functions).sum();
            let _ = writeln!(
                out,
                "  {rest:>6}  {}",
                number(common.len() - SHOWN, "other reason")
            );
        }
        let mut files: Vec<&File> = self
            .files
            .iter()
            .filter(|f| f.count(Kind::Boxed) > 0)
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.count(Kind::Boxed)));
        out.push_str("\nFiles with the most boxed functions:\n");
        for file in files.iter().take(SHOWN) {
            let _ = writeln!(out, "  {:>6}  {}", file.count(Kind::Boxed), file.shown);
        }
        let _ = writeln!(
            out,
            "\n--file {} lists one file's functions, --all every function, --format json is for tools.",
            files[0].shown
        );
        out
    }

    /// Every function of every file.
    pub fn every_function(&self) -> String {
        let listings = self
            .files
            .iter()
            .filter(|f| !f.functions.is_empty())
            .map(File::listing);
        listings.collect::<Vec<_>>().join("\n")
    }

    pub fn to_json(&self) -> Value {
        let reason = |r: &Option<Reason>| {
            r.as_ref()
                .map(|r| json!({ "line": r.line, "text": r.text }))
        };
        let files = self.files.iter().map(|file| {
            let functions = file.functions.iter().map(|f| {
                json!({ "name": f.name, "line": f.line, "compiled": f.kind.word(), "reason": reason(&f.reason) })
            });
            json!({
                "file": file.path, "shown": file.shown, "boxed_because": reason(&file.boxed_because),
                "typed": file.count(Kind::Typed), "boxed": file.count(Kind::Boxed),
                "functions": functions.collect::<Vec<_>>(),
            })
        });
        let reasons = self.common().into_iter().map(|c| {
            let line = c.example.reason.as_ref().map(|r| r.line);
            json!({
                "reason": c.reason, "functions": c.functions,
                "example": { "file": c.file.path, "function": c.example.name, "line": line },
            })
        });
        json!({
            "format": 1, "kind": "native-check", "program": self.program, "compiles": true, "typed_whole": self.typed,
            "typed": self.count(Kind::Typed), "boxed": self.count(Kind::Boxed), "unused": self.count(Kind::Unused),
            "reasons": reasons.collect::<Vec<_>>(), "files": files.collect::<Vec<_>>(),
        })
    }
}

impl File {
    /// Its functions in order, a line each.
    pub fn listing(&self) -> String {
        let mut out = format!(
            "{}: {} typed, {} boxed\n",
            self.shown,
            self.count(Kind::Typed),
            self.count(Kind::Boxed)
        );
        if let Some(why) = &self.boxed_because {
            let _ = writeln!(out, "  line {}: {}", why.line, why.text);
        }
        let width = self
            .functions
            .iter()
            .map(|f| f.name.chars().count())
            .max()
            .unwrap_or(0)
            .min(40);
        for f in &self.functions {
            let _ = write!(out, "  {:<6}  {:>5}  ", f.kind.word(), f.line);
            match &f.reason {
                Some(why) => {
                    let _ = writeln!(out, "{:<width$}  line {}: {}", f.name, why.line, why.text);
                }
                None => {
                    let _ = writeln!(out, "{}", f.name);
                }
            }
        }
        out
    }
}

/// What tools read of a program that does not compile.
pub fn refusal_json(program: &str, why: &CompileError) -> Value {
    // a parse error has its line in its words only
    let said = why
        .message
        .split_once(" at line ")
        .map_or("", |(_, rest)| rest);
    let digits = said.split(|c: char| !c.is_ascii_digit()).next();
    let line = if why.line > 0 {
        why.line
    } else {
        digits.and_then(|d| d.parse().ok()).unwrap_or(0)
    };
    json!({
        "format": 1, "kind": "native-check", "program": program, "compiles": false,
        "error": { "line": line, "text": why.message },
    })
}

fn number(n: usize, of: &str) -> String {
    format!("{n} {of}{}", if n == 1 { "" } else { "s" })
}
