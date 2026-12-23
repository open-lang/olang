//! Splitting a boxed program's C into several translation units, so the C
//! compiler can work on them at once and a rebuild after an edit compiles
//! only the units the edit changed (lib.rs keeps every unit's object in a
//! cache keyed by its C).
//!
//! Measured on a large application (3.3 million lines of C, 18 cores): one unit took
//! clang 138 s; 18 units on 18 cores took 3.4 s.
//!
//! Three things keep a unit's C the same when an edit is elsewhere:
//! - Units are cut where the functions' own text says (`chunk`), not by
//!   counting sizes over the whole program, so a function that grows
//!   moves no other function to another unit.
//! - Each unit carries only the declarations its code names
//!   (`UnitHeaders`), so a constant added elsewhere is not in its text.
//! - The setup's functions are cut the same way and named by their text
//!   (`setup_functions`).
//!
//! The first unit holds `main` and defines every global.

use std::collections::{HashMap, HashSet};

/// Below this many bytes of function definitions a program stays in one
/// unit: the split costs more than it gains.
const MIN_SPLIT_BYTES: usize = 1 << 20;

/// The size a unit aims at. Smaller units make a rebuild after an edit
/// quicker; each costs a C compiler run and the declarations it reads.
/// The same application on 4 jobs: an edit's C took 1.4 s to compile, and 2.0 s in units
/// of 512 KB; 128 KB gained nothing more.
const UNIT_BYTES: usize = 256 << 10;

/// Setup lines a setup function aims at: LLVM's time on a straight-line
/// function grows faster than its length (that application's
/// 41,857-line setup took 64 s on its own).
const SETUP_LINES: usize = 500;

fn env_bytes(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .map(|n| n.max(1))
}

/// Whether a program whose function definitions are `defs_len` bytes is
/// split when `jobs` C compilers may run at once. One job builds one unit.
/// `OLANG_AOT_MIN_UNIT_BYTES` overrides the smallest program split (the
/// tests split small programs with it).
pub fn splits(jobs: usize, defs_len: usize) -> bool {
    jobs > 1 && defs_len >= env_bytes("OLANG_AOT_MIN_UNIT_BYTES").unwrap_or(MIN_SPLIT_BYTES)
}

/// The C of a program is at least this many times as long as its source
/// (a large application's is over 20 times).
const C_PER_SOURCE_BYTE: usize = 8;

/// Whether to keep each module's C for the next build: for a program that
/// will be split, as far as its source tells before there is any C.
pub fn worth_keeping(jobs: usize, source_bytes: usize) -> bool {
    splits(jobs, source_bytes * C_PER_SOURCE_BYTE)
}

/// The bytes a unit aims at: `OLANG_AOT_UNIT_BYTES`, else `UNIT_BYTES`.
pub fn unit_bytes() -> usize {
    env_bytes("OLANG_AOT_UNIT_BYTES").unwrap_or(UNIT_BYTES)
}

/// The jobs to run at once when none are asked for: the machine's cores.
pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// Whether to cut after a piece of `len` bytes whose text hashes to
/// `hash`, aiming at `target` bytes between cuts: a cut is as likely as
/// the piece is large, and decided by the piece alone.
fn cuts_after(hash: u64, len: usize, target: usize) -> bool {
    hash % (target.max(1) as u64) < len as u64
}

/// The setup's statements as functions of a few hundred lines each, named
/// by their text (`ol_init<hash>`), and the calls that run them in order.
pub fn setup_functions(setup: &str) -> (Vec<String>, String) {
    let mut fns = Vec::new();
    let mut calls = String::new();
    let mut names = HashSet::new();
    let mut body = String::new();
    let mut lines = 0;
    let mut flush = |body: &mut String, fns: &mut Vec<String>, calls: &mut String| {
        let mut name = format!("ol_init{:016x}", crate::fnv64(body.as_bytes()));
        // the same statements twice: a second name
        let mut again = 1;
        while !names.insert(name.clone()) {
            name = format!("ol_init{:016x}_{again}", crate::fnv64(body.as_bytes()));
            again += 1;
        }
        fns.push(format!("void {name}(void) {{\n{body}}}\n"));
        calls.push_str(&format!("    {name}();\n"));
        body.clear();
    };
    for line in setup.lines() {
        body.push_str(line);
        body.push('\n');
        lines += 1;
        // cut only after a whole statement, where the line says to, so an
        // added line moves no cut but its own function's
        let whole = line.trim_end().ends_with(';');
        let cut =
            lines >= SETUP_LINES / 4 && cuts_after(crate::fnv64(line.as_bytes()), 1, SETUP_LINES);
        if whole && (cut || lines >= SETUP_LINES * 4) {
            flush(&mut body, &mut fns, &mut calls);
            lines = 0;
        }
    }
    if !body.is_empty() {
        flush(&mut body, &mut fns, &mut calls);
    }
    (fns, calls)
}

/// Every setup function's declaration, for the unit that calls them.
pub fn setup_declarations(fns: &[String]) -> String {
    fns.iter()
        .filter_map(|f| f.lines().next())
        .map(|head| format!("{};\n", head.trim_end_matches(" {")))
        .collect()
}

/// The function definitions in `defs`, one by one. Every definition
/// starts at the beginning of a line with `OL_FN`, or with the `#line`
/// directive on the line before it; their bodies are indented.
pub fn definitions(defs: &str) -> impl Iterator<Item = &str> {
    let mut starts: Vec<usize> = defs
        .match_indices("\nOL_FN ")
        .map(|(i, _)| {
            let above = defs[..i].rfind('\n').map_or(0, |end| end + 1);
            if defs[above..].starts_with("#line ") {
                above
            } else {
                i + 1
            }
        })
        .filter(|&start| start > 0)
        .collect();
    if !defs.is_empty() {
        starts.insert(0, 0);
    }
    starts.push(defs.len());
    let pieces: Vec<&str> = starts.windows(2).map(|w| &defs[w[0]..w[1]]).collect();
    pieces.into_iter()
}

/// What a definition declares, without its `#line` directive, its
/// parameters and its body: the same after an edit inside it, or one that
/// moves it to another line.
fn heading(piece: &str) -> &str {
    let code = match piece.strip_prefix("#line ") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, code)| code),
        None => piece,
    };
    code.split_once('(').map_or(code, |(head, _)| head)
}

/// `pieces`, in order, gathered into units of about `target` bytes. Where
/// a unit ends depends on the pieces near it only (content-defined
/// chunking), so a changed piece changes its own unit and, now and then,
/// the next one.
pub fn chunk<'a>(pieces: impl Iterator<Item = &'a str>, target: usize) -> Vec<String> {
    let target = target.max(1);
    let (least, most) = (target / 4, target.saturating_mul(4));
    let mut units = Vec::new();
    let mut unit = String::new();
    for piece in pieces {
        unit.push_str(piece);
        let natural = unit.len() >= least
            && cuts_after(crate::fnv64(heading(piece).as_bytes()), piece.len(), target);
        if natural || unit.len() >= most {
            units.push(std::mem::take(&mut unit));
        }
    }
    if !unit.is_empty() {
        units.push(unit);
    }
    units
}

/// The C identifiers in `text` (and, harmlessly, words inside its
/// strings and comments).
pub fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                return Some(&text[start..i]);
            }
            if b.is_ascii_digit() {
                // a number, `0x1f` or `10u` included: no identifier in it
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
        None
    })
}

/// The name a one-line declaration declares: `enum { NAME = .. }`, else
/// the last identifier before its first `(`, `[`, `;` or `=`. None when
/// there is no telling, and the line then goes in every unit.
pub fn declared_name(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix("enum {") {
        return identifiers(rest).next();
    }
    let end = line.find(['(', '[', ';', '='])?;
    identifiers(&line[..end]).last()
}

/// The program's declarations (globals, statics, prototypes: one a line)
/// and, for each unit, the ones it needs.
pub struct UnitHeaders<'a> {
    lines: Vec<&'a str>,
    /// The lines declaring each name.
    by_name: HashMap<&'a str, Vec<usize>>,
    /// Lines with no name found: in every unit.
    always: Vec<usize>,
    /// Names the runtime header's macros use: they count as used by every
    /// unit.
    runtime_names: HashSet<&'a str>,
}

impl<'a> UnitHeaders<'a> {
    pub fn new(declarations: &'a str, runtime_header: &'a str) -> Self {
        let lines: Vec<&str> = declarations.lines().collect();
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut always = Vec::new();
        for (k, line) in lines.iter().enumerate() {
            match declared_name(line) {
                Some(name) => by_name.entry(name).or_default().push(k),
                None if line.trim().is_empty() => {}
                None => always.push(k),
            }
        }
        UnitHeaders {
            lines,
            by_name,
            always,
            runtime_names: identifiers(runtime_header).collect(),
        }
    }

    /// The declarations `code` needs: those of the names it uses, and of
    /// the names those use, in the program's order.
    pub fn for_code(&self, code: &str) -> String {
        self.with(code, |_| false)
    }

    /// `for_code`, and every line `also` picks.
    pub fn with(&self, code: &str, also: impl Fn(&str) -> bool) -> String {
        fn take<'s>(lines: &[&'s str], k: usize, keep: &mut [bool], todo: &mut Vec<&'s str>) {
            if !keep[k] {
                keep[k] = true;
                todo.extend(identifiers(lines[k]));
            }
        }
        let mut keep = vec![false; self.lines.len()];
        let mut seen: HashSet<&str> = HashSet::new();
        let mut todo: Vec<&str> = identifiers(code)
            .chain(self.runtime_names.iter().copied())
            .collect();
        for &k in &self.always {
            take(&self.lines, k, &mut keep, &mut todo);
        }
        for (k, line) in self.lines.iter().enumerate() {
            if also(line) {
                take(&self.lines, k, &mut keep, &mut todo);
            }
        }
        while let Some(name) = todo.pop() {
            if !seen.insert(name) {
                continue;
            }
            if let Some(ks) = self.by_name.get(name) {
                for &k in ks {
                    take(&self.lines, k, &mut keep, &mut todo);
                }
            }
        }
        let mut out = String::new();
        for (k, line) in self.lines.iter().enumerate() {
            if keep[k] {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_is_cut_after_whole_statements() {
        let setup: String = (0..3000)
            .map(|i| format!("    k{i} = olr_int({i});\n"))
            .collect();
        let (fns, calls) = setup_functions(&setup);
        assert!(fns.len() > 1);
        assert_eq!(calls.lines().count(), fns.len());
        let joined: String = fns
            .iter()
            .map(|f| {
                f.lines()
                    .filter(|l| l.starts_with("    "))
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n"
            })
            .collect();
        assert_eq!(joined, setup);
        assert!(fns.iter().all(|f| f.lines().count() <= SETUP_LINES * 4 + 2));
    }

    #[test]
    fn an_added_setup_line_renames_one_function() {
        let setup: String = (0..3000)
            .map(|i| format!("    k{i} = olr_int({i});\n"))
            .collect();
        let added = setup.replacen(
            "    k1500 = olr_int(1500);\n",
            "    k1500 = olr_int(1500);\n    k9999 = olr_int(9999);\n",
            1,
        );
        let (before, _) = setup_functions(&setup);
        let (after, _) = setup_functions(&added);
        let changed = after.iter().filter(|f| !before.contains(f)).count();
        assert!(changed <= 2, "{changed} setup functions changed");
        let decls = setup_declarations(&after);
        assert_eq!(decls.lines().count(), after.len());
        assert!(
            decls
                .lines()
                .all(|l| l.starts_with("void ol_init") && l.ends_with("(void);"))
        );
    }

    #[test]
    fn definitions_split_at_each_function() {
        let defs = "OL_FN olv F0(void) {\n    return 0;\n}\nOL_FN olv W0(const olv *c) { return F0(); }\nOL_FN olv F1(void) {\n    return 1;\n}\n";
        let d: Vec<&str> = definitions(defs).collect();
        assert_eq!(d.len(), 3);
        assert_eq!(d.concat(), defs);
        assert!(d[1].starts_with("OL_FN olv W0"));
    }

    #[test]
    fn chunks_keep_everything_and_change_locally() {
        let pieces: Vec<String> = (0..2000)
            .map(|i| format!("OL_FN olv F{i}(void) {{ return {}; }}\n", i * 7))
            .collect();
        let units = chunk(pieces.iter().map(String::as_str), 4096);
        assert!(units.len() > 4);
        assert_eq!(units.concat(), pieces.concat());
        let mut edited = pieces.clone();
        edited[1000] = "OL_FN olv F1000(void) { return 1 + 2 + 3 + 4; }\n".into();
        let after = chunk(edited.iter().map(String::as_str), 4096);
        let changed = after.iter().filter(|u| !units.contains(u)).count();
        assert!(changed <= 2, "{changed} units changed");
    }

    #[test]
    fn small_programs_stay_in_one_unit() {
        assert!(!splits(18, 300_000));
        assert!(splits(18, 100 << 20));
        assert!(!splits(1, 100 << 20));
    }

    #[test]
    fn declared_names() {
        assert_eq!(declared_name("OL_VAR olv k00ff;"), Some("k00ff"));
        assert_eq!(
            declared_name("OL_FN olv F3(olv a0); /* f(x) */"),
            Some("F3")
        );
        assert_eq!(
            declared_name("static const char *rk2[] = { \"a\" };"),
            Some("rk2")
        );
        assert_eq!(
            declared_name("static olv kg1(void) { return k1; }"),
            Some("kg1")
        );
        assert_eq!(declared_name("enum { NC4 = 2 };"), Some("NC4"));
        assert_eq!(declared_name("#define X"), None);
    }

    #[test]
    fn a_unit_gets_the_declarations_it_names_and_theirs() {
        let decls = "OL_VAR olv k1;\nOL_VAR olv k2;\nOL_VAR int64_t site9;\nstatic olv kg2(void) { return olr_global(site9) ? k2 : 0; }\nOL_FN olv F0(void);\n#pragma once\n";
        let headers = UnitHeaders::new(decls, "#define OL_AT(f, l) (ol_line = (l))\n");
        let h = headers.for_code("OL_FN olv F0(void) { return kg2(); }\n");
        assert_eq!(
            h,
            "OL_VAR olv k2;\nOL_VAR int64_t site9;\nstatic olv kg2(void) { return olr_global(site9) ? k2 : 0; }\nOL_FN olv F0(void);\n#pragma once\n"
        );
        let all = headers.with("", |l| l.starts_with("OL_VAR "));
        assert!(all.contains("k1;") && all.contains("k2;") && all.contains("site9;"));
    }
}
