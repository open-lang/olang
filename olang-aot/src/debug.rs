//! olang's lines and names in the C, for debuggers, profilers and crash
//! reports.
//!
//! The generators write C with short names of their own (`v3`, `F12`) and
//! mark each function and each line of C with the olang line it is for.
//! When a function is finished one pass (`Debug::functions`) reads the
//! marks: for a build it writes `#line` directives, puts the C of one
//! olang line on one line, and gives functions, parameters and locals
//! their olang names; for a reader (`olang-aot c`) it only takes the
//! marks out.
//!
//! Names. A function `area` of `shapes.ol` is `area__shapes`, a top-level
//! `let total` is `total__shapes`, so no name meets one of the C library's
//! or another module's. A local or parameter keeps its name as it is. Where C
//! has a use for the name (`int`, `stdout`, a name the function's C calls),
//! or an earlier binding in the function has it, it gets a number:
//! `total_2`. The names hold no running numbers of the whole program's, so
//! adding a function leaves every other function's C as it was and the
//! build cache keeps its objects.

use crate::digest::{Digest, Digester};
use crate::report::line_of;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// Around a mark in generated C. Text from the program never holds the
/// byte: C strings have it escaped.
const MARK: char = '\u{1}';

/// The file the C that stands for no olang source is said to be in.
pub(crate) const NOT_OLANG: &str = "<olang-aot>";

/// The mark at the start of a function's C (its line begins with it):
/// where the function is declared and the olang names of its locals, as
/// pairs of a C name and an olang one.
pub fn function_mark(file: usize, line: u32, locals: &[(String, String)]) -> String {
    let mut out = format!("{MARK}f{file}:{}", line_of(line));
    for (c, name) in locals {
        let _ = write!(out, ",{c}={}", sanitize(name));
    }
    out.push(MARK);
    out
}

/// The mark at the start of a line of C inside a function: the olang line
/// it is for. A line without one belongs to the line above it.
pub fn line_mark(line: u32) -> String {
    format!("{MARK}{}{MARK}", line_of(line))
}

/// `name` as a C identifier's letters.
pub fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// The directive before C that stands for no olang source (nothing unless
/// `on`).
pub fn not_olang(on: bool) -> String {
    if on {
        format!("#line 1 \"{NOT_OLANG}\"\n")
    } else {
        String::new()
    }
}

/// The names one module's functions write, file-scope or not.
#[derive(Default)]
pub(crate) struct Used(HashSet<String>);

/// Them in order, and a digest of what the program called each.
#[derive(Debug)]
pub(crate) struct NamesUsed {
    pub(crate) tokens: Vec<String>,
    pub(crate) answers: Digest,
}

/// What settles the marks of one program.
pub struct Debug {
    /// Write lines and names; otherwise only take the marks out.
    on: bool,
    /// The source files, by the number function marks name them with.
    files: Vec<PathBuf>,
    /// The part of a name that says its module, for each file.
    modules: Vec<String>,
    /// The file-scope names: the generator's, and what each becomes.
    names: HashMap<String, String>,
    /// How many times each such name was asked for.
    taken: HashMap<String, usize>,
    /// Names no local may take: C's, and those the runtime header's
    /// macros expand to.
    reserved: HashSet<String>,
    /// Threads to settle a large program's functions on.
    jobs: usize,
    /// For a program of several files whose lines are numbered on from
    /// one file to the next (modules.rs): the lines before each file. The
    /// marks then hold those lines, and a mark's file is the one its line
    /// is in.
    bases: Vec<u32>,
}

impl Debug {
    /// `runtime` is the C header the program is compiled with.
    pub fn new(on: bool, files: Vec<PathBuf>, runtime: &str) -> Debug {
        let stems: Vec<String> = files
            .iter()
            .map(|f| sanitize(&f.file_stem().unwrap_or_default().to_string_lossy()))
            .collect();
        let mut count: HashMap<&str, usize> = HashMap::new();
        for s in &stems {
            *count.entry(s).or_default() += 1;
        }
        // two files of one name are told apart by a hash of their paths,
        // which stays the same when the program gains a file
        let modules = stems
            .iter()
            .zip(&files)
            .map(|(stem, file)| match count[stem.as_str()] {
                1 => stem.clone(),
                _ => format!(
                    "{stem}_{:06x}",
                    crate::fnv64(file.to_string_lossy().as_bytes()) & 0xff_ffff
                ),
            })
            .collect();
        let mut reserved: HashSet<String> = C_WORDS.split_whitespace().map(String::from).collect();
        reserved.extend(macro_words(runtime));
        Debug {
            on,
            files,
            modules,
            names: HashMap::new(),
            taken: HashMap::new(),
            reserved,
            jobs: 1,
            bases: Vec::new(),
        }
    }

    /// This, for a program whose files' lines follow on from `bases`.
    pub fn with_bases(self, bases: Vec<u32>) -> Debug {
        Debug { bases, ..self }
    }

    /// The file a marked line is in, and its line there.
    fn locate(&self, file: usize, line: u32) -> (usize, u32) {
        match self.bases.iter().rposition(|&b| b < line) {
            Some(k) => (k, line - self.bases[k]),
            None => (file, line),
        }
    }

    /// This, working on `jobs` threads.
    pub fn with_jobs(self, jobs: usize) -> Debug {
        Debug { jobs, ..self }
    }

    /// Whether the C gets olang's lines and names.
    pub fn on(&self) -> bool {
        self.on
    }

    /// Give the file-scope C name `c` the olang name `name` of file
    /// `file`, with `role` after it when it is not the thing itself.
    pub fn name(&mut self, c: impl Into<String>, name: &str, file: usize, role: &str) {
        if !self.on {
            return;
        }
        let whole = format!("{}__{}{role}", sanitize(name), self.modules[file]);
        // a digit cannot start a C name
        let whole = if whole.starts_with(|ch: char| ch.is_ascii_digit()) {
            format!("_{whole}")
        } else {
            whole
        };
        let mut unique = whole.clone();
        while let Some(again) = self.taken.get_mut(&unique) {
            // a numbered name may be another's own (`area_2__shapes`
            // cannot, `area__shapes_2` of a file `shapes_2.ol` can)
            *again += 1;
            unique = format!("{whole}_{again}");
        }
        self.taken.insert(unique.clone(), 1);
        self.names.insert(c.into(), unique);
    }

    /// C outside functions (declarations, the setup) with its file-scope
    /// names replaced.
    pub fn text(&self, c: String) -> String {
        if !self.on || self.names.is_empty() {
            return c;
        }
        let mut out = String::with_capacity(c.len() + c.len() / 8);
        replace_names(&c, &mut out, |token| {
            self.names.get(token).map(String::as_str)
        });
        out
    }

    /// The directive before C that stands for no olang source.
    pub fn not_olang(&self) -> String {
        not_olang(self.on)
    }

    /// `functions`, with the file-scope names it looks for added to `used`.
    pub(crate) fn functions_noting(&self, c: &str, used: &mut Used) -> String {
        if self.on {
            for line in c.lines() {
                names_in(unmarked(line).1, |token| {
                    if !used.0.contains(token) {
                        used.0.insert(token.to_string());
                    }
                });
            }
        }
        self.functions(c)
    }

    /// What this answers for the names in `used`.
    pub(crate) fn names_used(&self, used: Used) -> NamesUsed {
        let mut tokens: Vec<String> = used.0.into_iter().collect();
        tokens.sort_unstable();
        let answers = self.answers(&tokens);
        NamesUsed { tokens, answers }
    }

    /// Whether this gives each of the names the same name, or none, as
    /// when they were used. What else settles a function's C is its text,
    /// its file's path, whether lines are on, and the compiler.
    pub(crate) fn still_names(&self, used: &NamesUsed) -> bool {
        self.answers(&used.tokens) == used.answers
    }

    fn answers(&self, tokens: &[String]) -> Digest {
        let mut digester = Digester::new();
        for token in tokens {
            // no name has a NUL or a 1 byte in it
            match self.names.get(token) {
                Some(name) => {
                    digester.add(name.as_bytes());
                    digester.add(&[0]);
                }
                None => digester.add(&[1]),
            }
        }
        digester.finish()
    }

    /// The marked functions in `c`, settled. What comes after them in the
    /// file needs `not_olang` before it.
    pub fn functions(&self, c: &str) -> String {
        let mut starts: Vec<usize> = c
            .match_indices(MARK)
            .filter(|&(i, _)| {
                c[i + 1..].starts_with('f') && (i == 0 || c.as_bytes()[i - 1] == b'\n')
            })
            .map(|(i, _)| i)
            .collect();
        starts.push(c.len());
        let pieces: Vec<&str> = starts.windows(2).map(|w| &c[w[0]..w[1]]).collect();
        // a large application's functions are over 100 MB of C
        let threads = if c.len() < 1 << 20 {
            1
        } else {
            self.jobs.max(1)
        };
        // functions differ in size: many small shares keep the threads even
        let shares: Vec<&[&str]> = pieces
            .chunks(pieces.len().div_ceil(threads * 16).max(1))
            .collect();
        let settled = crate::parallel::in_order(threads, &shares, |some| {
            let mut out = String::new();
            for piece in *some {
                self.function(piece, &mut out);
            }
            out
        });
        c[..starts[0]].to_string() + &settled.concat()
    }

    /// One function's C, from its mark to the next function's.
    fn function(&self, piece: &str, out: &mut String) {
        let (mark, body) = piece[1..].split_once(MARK).expect("a mark ends");
        if !self.on {
            for line in body.split_inclusive('\n') {
                out.push_str(unmarked(line).1);
            }
            return;
        }
        let mut parts = mark[1..].split(',');
        let (file, line) = parts
            .next()
            .and_then(|place| place.split_once(':'))
            .expect("a function's place");
        let file: usize = file.parse().expect("a file's number");
        let line = line.parse::<u32>().expect("a line").max(1);
        let (mut file, mut line) = self.locate(file, line);
        let locals = self.local_names(body, parts.filter_map(|pair| pair.split_once('=')));
        let name = |token: &str| {
            locals
                .get(token)
                .or_else(|| self.names.get(token))
                .map(String::as_str)
        };
        let shown = |file: usize| crate::cgen::c_string(&self.files[file].display().to_string());
        let _ = writeln!(out, "#line {line} {}", shown(file));
        let mut first = true;
        for c in body.lines() {
            let (mark, c) = unmarked(c);
            let c = c.trim_start();
            if c.is_empty() {
                continue;
            }
            let (in_file, here) = match mark {
                Some(m) => self.locate(file, m),
                None => (file, line),
            };
            if in_file != file {
                let _ = write!(out, "\n#line {here} {}\n", shown(in_file));
            } else if first {
            } else if here == line {
                out.push(' ');
            } else if here == line + 1 {
                out.push('\n');
            } else {
                let _ = write!(out, "\n#line {here}\n");
            }
            first = false;
            (file, line) = (in_file, here);
            replace_names(c, out, name);
        }
        out.push('\n');
    }

    /// What each local of a function is called, given the C names and
    /// olang names its mark pairs.
    fn local_names<'p>(
        &self,
        body: &str,
        pairs: impl Iterator<Item = (&'p str, &'p str)>,
    ) -> HashMap<&'p str, String> {
        let pairs: Vec<(&str, &str)> = pairs.collect();
        if pairs.is_empty() {
            return HashMap::new();
        }
        let mut taken: HashSet<&str> = HashSet::new();
        for line in body.lines() {
            names_in(unmarked(line).1, |token| {
                taken.insert(token);
            });
        }
        // the C names being replaced are free again
        for (c, _) in &pairs {
            taken.remove(c);
        }
        let mut given: HashSet<String> = HashSet::new();
        let mut out = HashMap::new();
        for (c, name) in pairs {
            // `_` and a macro's made-up names say nothing
            if !name.contains(|ch: char| ch.is_ascii_alphabetic())
                || name.starts_with(|ch: char| ch.is_ascii_digit())
            {
                continue;
            }
            // system macros are mostly all capitals: those names, and the
            // ones with the `__` of file-scope names, always get a number
            let free = |candidate: &str, given: &HashSet<String>| {
                !taken.contains(candidate)
                    && !self.reserved.contains(candidate)
                    && !given.contains(candidate)
            };
            let plain = name.contains(|ch: char| ch.is_ascii_lowercase())
                && !name.contains("__")
                && !name.starts_with('_');
            let mut unique = name.to_string();
            let mut again = 1;
            while !free(&unique, &given) || (again == 1 && !plain) {
                again += 1;
                unique = format!("{name}_{again}");
            }
            given.insert(unique.clone());
            out.insert(c, unique);
        }
        out
    }
}

/// A line's mark, if it starts with one, and the rest.
fn unmarked(line: &str) -> (Option<u32>, &str) {
    match line
        .strip_prefix(MARK)
        .and_then(|rest| rest.split_once(MARK))
    {
        Some((mark, rest)) => (mark.parse().ok().filter(|&l| l > 0), rest),
        None => (None, line),
    }
}

/// Walk one or more lines of C: `name` is given every identifier that is
/// not a member (`->len`, `.f`), `other` everything between them.
/// Strings, character literals, comments and numbers are `other`.
fn walk<'c>(c: &'c str, mut step: impl FnMut(&'c str, bool)) {
    let bytes = c.as_bytes();
    let mut other = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = c[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| i + 2 + end + 2);
            }
            b if b.is_ascii_digit() => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let before = &bytes[..start];
                if !(before.ends_with(b".") || before.ends_with(b"->")) {
                    step(&c[other..start], false);
                    step(&c[start..i], true);
                    other = i;
                }
            }
            _ => i += 1,
        }
    }
    if other < c.len() {
        step(&c[other..], false);
    }
}

fn names_in<'c>(c: &'c str, mut found: impl FnMut(&'c str)) {
    walk(c, |text, is_name| {
        if is_name {
            found(text)
        }
    });
}

fn replace_names<'n>(c: &str, out: &mut String, name: impl Fn(&str) -> Option<&'n str>) {
    walk(c, |text, is_name| {
        out.push_str(if is_name {
            name(text).unwrap_or(text)
        } else {
            text
        });
    });
}

/// The C of a function whose `n` temps (`t0`, `t1`, ...) are the elements
/// of its array `t_`.
pub(crate) fn temps_in_array(c: &str, n: usize) -> String {
    let elements: Vec<String> = (0..n).map(|t| format!("t_[{t}]")).collect();
    let mut out = String::with_capacity(c.len() + c.len() / 8);
    replace_names(c, &mut out, |token| {
        let t: usize = token.strip_prefix('t')?.parse().ok()?;
        elements.get(t).map(String::as_str)
    });
    out
}

/// The names the macros of a C header expand to, so a local of that name
/// would change what the macro means. A macro's own name counts too.
fn macro_words(header: &str) -> HashSet<String> {
    let mut words = HashSet::new();
    let mut lines = header.lines();
    while let Some(line) = lines.next() {
        let Some(define) = line.trim_start().strip_prefix("#define ") else {
            continue;
        };
        let mut text = define.to_string();
        while text.ends_with('\\') {
            text.pop();
            text.push_str(lines.next().unwrap_or_default());
        }
        let name_ends = text
            .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .unwrap_or(text.len());
        let (name, rest) = text.split_at(name_ends);
        words.insert(name.to_string());
        let (parameters, expansion) = match rest.strip_prefix('(').and_then(|r| r.split_once(')')) {
            Some((parameters, expansion)) => (parameters, expansion),
            None => ("", rest),
        };
        let parameters: HashSet<&str> = parameters.split(',').map(str::trim).collect();
        names_in(expansion, |word| {
            if !parameters.contains(word) {
                words.insert(word.to_string());
            }
        });
    }
    words
}

/// C's keywords (C23's and the GNU ones too) and the lower-case macros of
/// the system headers the runtime headers include, on Linux and macOS.
const C_WORDS: &str = "alignas alignof asm auto bool break case char const constexpr continue default do double \
    else enum extern false float for goto if inline int long main near far nullptr register restrict return short \
    signed sizeof static static_assert struct switch thread_local true typedef typeof typeof_unqual union unsigned \
    void volatile while errno environ linux unix i386 stdin stdout stderr signgam math_errhandling sched_priority \
    sa_handler sa_sigaction sv_onstack w_termsig w_coredump w_retcode w_stopval w_stopsig ru_first ru_last ifc_buf \
    ifc_req ifr_addr ifr_broadaddr ifr_curcap ifr_data ifr_devmtu ifr_dstaddr ifr_flags ifr_intval ifr_kpi ifr_media \
    ifr_metric ifr_mtu ifr_phys ifr_reqcap ifr_route_refcnt ifr_wake_flags pseudo_AF_HDRCMPLT pseudo_AF_KEY \
    pseudo_AF_PIP pseudo_AF_RTIP pseudo_AF_XTP";

/// The flags that make the C compiler keep the lines and names: full
/// debug information, without columns, which would be the C's.
pub const C_FLAGS: &[&str] = &["-g", "-gno-column-info"];

/// A source file as the `#line` directives name it: whole, so a debugger
/// finds it from any folder, and an object from the build cache never
/// names another program's file.
pub fn source_path(file: &Path) -> PathBuf {
    std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNTIME: &str = "#define OL_W(ln) (d_ + \\\n    (ln))\n#define PLAIN hidden\n";

    fn debug(on: bool) -> Debug {
        let mut d = Debug::new(
            on,
            vec![
                "/p/shapes.ol".into(),
                "/p/b/util.ol".into(),
                "/p/c/util.ol".into(),
            ],
            RUNTIME,
        );
        d.name("F0", "area", 0, "");
        d.name("F1", "area", 0, "");
        d.name("F2", "scale", 1, "");
        d
    }

    fn marked(locals: &[(&str, &str)], lines: &[(u32, &str)]) -> String {
        let locals: Vec<(String, String)> = locals
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let mut c = function_mark(0, 3, &locals) + "int F0(int v0) {\n";
        for (line, text) in lines {
            c.push_str(&format!("{}    {text}\n", line_mark(*line)));
        }
        c + "}\n"
    }

    #[test]
    fn plain_c_loses_only_its_marks() {
        let c = marked(&[("v0", "w")], &[(4, "v0 = F1(v0);"), (4, "return v0;")]);
        assert_eq!(
            debug(false).functions(&c),
            "int F0(int v0) {\n    v0 = F1(v0);\n    return v0;\n}\n"
        );
    }

    #[test]
    fn the_c_of_a_line_is_on_that_line() {
        let c = marked(
            &[("v0", "w")],
            &[
                (4, "v0 = 1;"),
                (4, "v0 = 2;"),
                (9, "v0 = 3;"),
                (4, "return v0;"),
            ],
        );
        assert_eq!(
            debug(true).functions(&c),
            "#line 3 \"/p/shapes.ol\"\nint area__shapes(int w) {\nw = 1; w = 2;\n#line 9\nw = 3;\n#line 4\nreturn w; }\n"
        );
    }

    #[test]
    fn names_in_strings_members_and_comments_stay() {
        let c = marked(
            &[("v0", "w")],
            &[(3, "put(\"v0 \\\" v0\", p->v0, 0x1v0); /* v0 */ v0 = 'v';")],
        );
        assert!(
            debug(true)
                .functions(&c)
                .contains("put(\"v0 \\\" v0\", p->v0, 0x1v0); /* v0 */ w = 'v';")
        );
    }

    #[test]
    fn a_name_c_has_a_use_for_gets_a_number() {
        let locals = [
            ("v1", "int"),
            ("v2", "x"),
            ("v3", "x"),
            ("v4", "free"),
            ("v5", "hidden"),
            ("v6", "EOF"),
            ("v7", "ln"),
        ];
        let c = marked(&locals, &[(3, "free(v1, v2, v3, v4, v5, v6, v7);")]);
        let settled = debug(true).functions(&c);
        assert!(
            settled.contains("free(int_2, x, x_2, free_2, hidden_2, EOF_2, ln);"),
            "{settled}"
        );
    }

    /// The C compiler lists the macros its own system headers define, so a
    /// new SDK or C library that brings one is seen here.
    #[test]
    fn the_system_headers_macros_are_no_locals_names() {
        use std::process::{Command, Stdio};
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
        for runtime in [crate::cgen::RUNTIME, crate::boxed::RUNTIME_H] {
            let header =
                std::env::temp_dir().join(format!("olang-aot-macros-{}.h", std::process::id()));
            std::fs::write(&header, runtime).unwrap();
            let listed = Command::new(&cc)
                .args(["-dM", "-E", "-x", "c"])
                .arg(&header)
                .stderr(Stdio::null())
                .output();
            let _ = std::fs::remove_file(&header);
            let Ok(listed) = listed else {
                eprintln!("no `{cc}`; skipped");
                return;
            };
            assert!(listed.status.success());
            let reserved = Debug::new(true, Vec::new(), runtime).reserved;
            // `#define NAME ...`; one with parameters is no use of a local
            let missing: Vec<&str> = std::str::from_utf8(&listed.stdout)
                .unwrap()
                .lines()
                .filter_map(|line| line.strip_prefix("#define ")?.split_whitespace().next())
                .filter(|name| {
                    name.starts_with(|ch: char| ch.is_ascii_lowercase()) && !name.contains('(')
                })
                .filter(|name| !reserved.contains(*name))
                .collect();
            assert!(missing.is_empty(), "not in C_WORDS: {missing:?}");
        }
    }

    #[test]
    fn functions_are_named_by_module() {
        let d = debug(true);
        let c = d.text("F0(F1, F2);".to_string());
        let (one, rest) = c
            .split_once("(area__shapes_2, scale__util_")
            .expect("numbered and told apart");
        assert_eq!(one, "area__shapes");
        assert_eq!(rest.len(), "123456);".len());
    }
}
