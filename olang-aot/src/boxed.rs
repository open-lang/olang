//! The boxed back end: a whole program, modules included, compiled to C
//! where every value is boxed (`olv`, see `runtime/src/lib.rs`).
//!
//! This is what a program the typed back end refuses compiles to. Control
//! flow, variables, calls between the program's own functions, closures
//! and modules are C; what a value *does* (an operator on kinds the C fast
//! paths do not cover, a stdlib call, a struct literal, a pattern) is the
//! interpreter's own code, reached through the runtime, so it means what
//! it means under `olang run`. The typed back end stays the fast path;
//! moving work from here to there, function by function, is how boxed code
//! gets faster.
//!
//! Refused here, with the line: `impl`/traits, decorators, `meta fn`,
//! `par for`, assigning a variable a closure captured, a nested `fn` that
//! captures, and a `use` that does not resolve to a file.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use olang::ast::{
    self, Argument, BinaryOp, Expr, FieldValue, MapEntry, MatchArm, Pattern, ShareDecl, Statement,
    TemplatePart, UnaryOp, UseDecl, UseItem,
};

use crate::CompileError;
use crate::capabilities::{self, Profile};
use crate::debug::{Debug, function_mark, line_mark};
use crate::digest::{Digest, Digester};
use crate::report::{c_place, line_of, place};
use crate::walk::{mentions, name_counts};

mod explain;
mod kept;
mod view;

use kept::Kept;
use view::View;

pub(crate) type FnId = usize;
pub(crate) type ModId = usize;
type GlobalId = usize;
pub(crate) type VariantId = usize;

pub(crate) const RUNTIME_H: &str = include_str!("rt/olang_boxed.h");

/// A name at a module's top level.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Name {
    Func(FnId),
    Global(GlobalId),
    /// A module brought in by a plain `use`.
    Module(ModId),
    /// Whatever the interpreter knows by the name: a declared type, a
    /// builtin.
    Interp,
    /// A variant of an enum the program declares (`Loader::variants`).
    Variant(VariantId),
    /// A member of one of olang's own modules, taken by name (`use fs
    /// { read_file as slurp }`): the module, and its name there.
    Olang(String, String),
}

/// How a `use` comes to bind a name, which says what it does where the
/// file binds that name itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Asked {
    /// Listed, the item at this place (the module's alias: the place
    /// after the last): an error.
    Listed(usize),
    /// By `*`: the file's own stays.
    Everything,
    /// A variant of an enum whose type is listed: replaces it.
    Variant,
    /// The module's own name: bound only where nothing else is.
    Module,
}

/// A name a `use` binds.
#[derive(Clone, Debug)]
pub(crate) struct Import {
    pub(crate) name: String,
    pub(crate) value: Name,
    pub(crate) asked: Asked,
}

/// What binds a name at a file's top level.
#[derive(Clone, Debug)]
enum Binder {
    Own(Name),
    Import(Name),
}

/// A name that a file's top level binds more than once, to different
/// things, with code that may read it in between (`use m { a }`, then
/// `let a = a()`). What it is depends on when it is read, so it lives in a
/// global that each binding writes.
pub(crate) struct Rebound {
    global: GlobalId,
    /// The file's function of that name, which is there before its
    /// declaration runs.
    function: Option<FnId>,
    /// Everything it may be, but for the file's own `let`.
    pub(crate) values: Vec<Name>,
}

/// An import of a name the file already binds.
#[derive(Clone, Debug)]
struct Refusal {
    /// The item's place in the `use`.
    item: usize,
    message: String,
    /// Set where an earlier import bound the name too: the global, and
    /// that import. The run takes a binding that still has an import's
    /// value for the import's.
    unless_same: Option<(GlobalId, String, Name)>,
}

/// What a top-level statement does to the names of its file, beyond what
/// the compiler resolves by itself.
#[derive(Clone, Default, Debug)]
struct Effect {
    writes: Vec<(GlobalId, String, Name)>,
    refused: Vec<Refusal>,
}

pub(crate) struct Module {
    path: PathBuf,
    /// The `use`s inside each statement's functions and blocks.
    nested: Vec<Vec<UseDecl>>,
    /// The file as errors name it.
    pub(crate) display: String,
    pub(crate) statements: Vec<Statement>,
    /// Every top-level name, after the module's own declarations and its
    /// imports.
    pub(crate) scope: HashMap<String, Name>,
    /// What an importer may take.
    pub(crate) exports: HashMap<String, Name>,
    /// The names the run's module value has, in its order (`__macros__`
    /// among them), as the error for a name it lacks lists them.
    shares: Vec<String>,
    /// Its `meta fn`s: an import may name one, and binds nothing, for the
    /// parser expanded its uses.
    macros: Vec<String>,
    /// Of everything its statements were made from.
    tree: Digest,
    /// How long its source is.
    source_bytes: usize,
}

/// A variant of an enum at a file's top level.
#[derive(Clone, Debug)]
pub(crate) struct VariantInfo {
    module: ModId,
    type_name: String,
    name: String,
    /// Whether it holds no values.
    plain: bool,
}

pub(crate) struct FnInfo {
    pub(crate) module: ModId,
    pub(crate) decl: ast::FunctionDecl,
    pub(crate) line: u32,
}

pub struct Compiled {
    /// The whole program, or with `units` every declaration they draw on
    /// (kept as `ol.h` for a reader; the units do not include it).
    pub c: String,
    /// Translation units, each whole: the runtime header and the
    /// declarations its code names (split.rs). The first defines the
    /// globals and `main`. Empty for a program in one unit.
    pub units: Vec<String>,
    /// The islands' translation units (island.rs), compiled beside `c`.
    pub islands: Vec<String>,
    /// The module files compiled, in load order.
    pub files: Vec<PathBuf>,
    /// What the program can reach (capabilities.rs).
    pub capabilities: Profile,
    /// Each file's functions, when `compile_with` was asked to explain.
    pub explained: Vec<crate::explain::File>,
}

/// What the program whose entry is `entry` can reach, without compiling
/// it (a typed program's profile).
pub fn capabilities(entry: &Path, source: &str) -> Result<Profile, CompileError> {
    let mut cx = Loader::new(entry);
    cx.load(entry, Some(source.to_string()), 0)?;
    Ok(capabilities::profile(&cx))
}

/// Compile the program whose entry is `entry`.
pub fn compile(entry: &Path, source: &str) -> Result<Compiled, CompileError> {
    compile_units(entry, source, 1, false)
}

/// Compile the program whose entry is `entry` into about `units`
/// translation units, so the C compiler can run on several at once. With
/// `units` 1, or a program too small to be worth splitting, `c` is the
/// whole program and `units` is empty; otherwise `c` is the header every
/// unit includes as `ol.h`. With `lines` the C has olang's lines and names
/// (debug.rs).
pub fn compile_units(
    entry: &Path,
    source: &str,
    units: usize,
    lines: bool,
) -> Result<Compiled, CompileError> {
    compile_with(entry, source, units, lines, None, None, || {})
}

/// `compile_units`, with the C of each module kept in the folder `keep_in`
/// for the next build (kept.rs), and `loaded` called once the program's files are read
/// and found to parse, while the C is still to be made. With `explain`, why
/// the typed back end refused the program, it says of each function whether
/// it is typed or boxed (explain.rs).
pub(crate) fn compile_with(
    entry: &Path,
    source: &str,
    units: usize,
    lines: bool,
    keep_in: Option<&Path>,
    explain: Option<&CompileError>,
    loaded: impl FnOnce(),
) -> Result<Compiled, CompileError> {
    let jobs = units;
    let mut cx = Loader::new(entry);
    cx.entry_source = source.to_string();
    let loading = crate::times::phase("parse and load");
    {
        let _phase = crate::times::phase("of it, parse ahead");
        cx.parse_ahead(entry, source, units);
    }
    let root = cx.load(entry, Some(source.to_string()), 0)?;
    drop(loading);
    debug_assert_eq!(root, 0);
    loaded();
    let source_bytes = cx.mods.iter().map(|m| m.source_bytes).sum();
    let keep_in = keep_in.filter(|_| crate::split::worth_keeping(units, source_bytes));
    let store = keep_in.and_then(kept::Store::open);
    let shared = Shared::new(&cx, lines, units, store);
    let (c, units) = Assembly::default().program(&shared, units)?;
    let islands = shared.island_c;
    let _phase = crate::times::phase("capabilities");
    let compiled = Compiled {
        c,
        units,
        files: cx.mods.iter().map(|m| m.path.clone()).collect(),
        capabilities: capabilities::profile(&cx),
        islands,
        explained: explain
            .map(|refusal| explain::files(&cx, refusal, jobs))
            .unwrap_or_default(),
    };
    // a large program's trees take 0.2 s to free: not waited for
    std::thread::spawn(move || drop(cx));
    Ok(compiled)
}

// ------------------------------------------------------------------ load

pub(crate) struct Loader {
    pub(crate) mods: Vec<Module>,
    by_path: HashMap<PathBuf, ModId>,
    pub(crate) funcs: Vec<FnInfo>,
    variants: Vec<VariantInfo>,
    n_globals: usize,
    /// Globals' names, for comments.
    global_names: Vec<String>,
    /// The module each global is a `let` of.
    global_modules: Vec<ModId>,
    /// In a mutex so the threads that make the C can share the rest of the
    /// loader; only the thread that loads uses it.
    resolver: std::sync::Mutex<olang::Interpreter>,
    /// The file each `use` names, by the importing file and the dotted path.
    use_files: HashMap<(PathBuf, String), Result<PathBuf, String>>,
    /// Modules parsed ahead (`parse_ahead`) and not loaded yet.
    parsed: HashMap<PathBuf, ParsedModule>,
    entry_dir: PathBuf,
    /// Modules being loaded: a cycle refers to a module before its
    /// exports exist.
    loading: HashSet<ModId>,
    /// The module each `use` (by its module and path) loaded.
    pub(crate) uses: HashMap<(ModId, Vec<String>), ModId>,
    /// The `use`s in blocks of a module that was loading then, which had
    /// not all its names yet: its file runs them after it has loaded.
    unsettled_uses: Vec<(ModId, UseDecl, u32)>,
    /// Each `use` of a module of olang's own (`use fs { read_file }`).
    pub(crate) olang_uses: Vec<UseDecl>,
    /// Those inside a block that take everything (`use gui { * }`) from a
    /// module whose members this compiler cannot list.
    unlisted_wildcards: Vec<UseDecl>,
    /// What each `use` inside a block binds there.
    pub(crate) nested_uses: HashMap<(ModId, UseDecl), Vec<Import>>,
    /// The names a file binds more than once.
    pub(crate) rebound: HashMap<(ModId, String), Rebound>,
    /// By a top-level statement's place in its file.
    effects: HashMap<(ModId, usize), Effect>,
    /// The top-level names that code may read before the statement that
    /// binds them has run, and that statement's place in its file.
    read_early: HashMap<(ModId, String), usize>,
    /// The first top-level statement that may run a function, or an
    /// impl's or a trait's methods (by their statement), for those that
    /// may run before their file's last binding.
    function_runs: HashMap<(ModId, String), usize>,
    /// The globals that hold olang's value of their name until bound.
    olang_first: Vec<(ModId, GlobalId, String)>,
    methods_run: HashMap<(ModId, usize), usize>,
    /// A `use` inside a block that did not resolve: its error.
    nested_errors: HashMap<(ModId, UseDecl), String>,
    /// The entry file as it was named, and its source: an uncaught
    /// error's report shows them as `olang run` does.
    entry_shown: String,
    entry_source: String,
    /// The modules the project's Rust `[extensions]` add to olang
    /// (`use tray`). The binary installs them before it runs, as the
    /// project's own olang does; at compile time they are not installed,
    /// so olang's module list does not have them.
    pub(crate) extension_modules: HashSet<String>,
    /// What an interpreter binds before a program runs, listed when the
    /// first undefined name is looked for.
    prelude: std::sync::OnceLock<HashSet<String>>,
}

/// The names of a file that its code may read before they are bound: those
/// that a statement names above the binding (or in it), itself or through
/// the functions it names, which may name more. Any statement may call any
/// method declared above it.
#[derive(Default)]
struct EarlyReads {
    /// Where each such name is first bound.
    names: HashMap<String, usize>,
    /// The first statement that may run each function met.
    functions: HashMap<String, usize>,
    /// The same for the methods of an impl or a trait, by its statement.
    methods: HashMap<usize, usize>,
}

impl EarlyReads {
    fn of(statements: &[Statement], runs: &[bool], first_bound: &HashMap<&str, usize>) -> Self {
        let mut early = EarlyReads::default();
        let Some(last_bound) = first_bound.values().copied().max() else {
            return early;
        };
        let mut bodies: HashMap<&str, Vec<&ast::FunctionDecl>> = HashMap::new();
        for st in statements {
            if let Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) =
                unlocate(st, 0).1
            {
                bodies.entry(&f.name).or_default().push(f);
            }
        }
        let mut methods: Vec<usize> = Vec::new();
        for (index, st) in statements.iter().enumerate().take(last_bound + 1) {
            let st = unlocate(st, 0).1;
            let mut named = HashSet::new();
            match st {
                Statement::ImplDecl(_)
                | Statement::TraitDecl(_)
                | Statement::ShareDecl(ShareDecl::Impl(_) | ShareDecl::Trait(_)) => {
                    methods.push(index)
                }
                Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d)) => {
                    named_in(serde_json::to_value(&d.value), &mut named)
                }
                st if runs[index] => named_in(serde_json::to_value(st), &mut named),
                _ => {}
            }
            // a literal runs nothing
            if named.is_empty() {
                continue;
            }
            for declared in methods.drain(..) {
                early.methods.insert(declared, index);
                named_in(
                    serde_json::to_value(unlocate(&statements[declared], 0).1),
                    &mut named,
                );
            }
            let mut waiting: Vec<String> = named.into_iter().collect();
            while let Some(name) = waiting.pop() {
                if let Some(bound) = first_bound.get(name.as_str())
                    && *bound >= index
                {
                    early.names.insert(name, *bound);
                } else if let Some(functions) = bodies.get(name.as_str())
                    && !early.functions.contains_key(&name)
                {
                    let mut named = HashSet::new();
                    functions
                        .iter()
                        .for_each(|f| named_in(serde_json::to_value(f), &mut named));
                    early.functions.insert(name, index);
                    waiting.extend(named);
                }
            }
        }
        early
    }
}

/// The names `code` (as JSON) reads or assigns, whatever binds them there.
fn named_in(code: serde_json::Result<serde_json::Value>, out: &mut HashSet<String>) {
    fn walk(v: &serde_json::Value, out: &mut HashSet<String>) {
        match v {
            serde_json::Value::Object(o) => {
                for (key, x) in o {
                    let name = match key.as_str() {
                        "Identifier" => Some(x),
                        "LocalRef" | "LocalAssign" => x.get("name"),
                        "Assignment" => x.get("target"),
                        _ => None,
                    };
                    if let Some(serde_json::Value::String(name)) = name {
                        out.insert(name.clone());
                    }
                    walk(x, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    if let Ok(v) = code {
        walk(&v, out);
    }
}

fn unlocate(st: &Statement, line: u32) -> (u32, &Statement) {
    match st {
        Statement::Located { line, column, stmt } => unlocate(stmt, place(*line, *column)),
        other => (line, other),
    }
}

fn err<T>(line: u32, msg: impl Into<String>) -> Result<T, CompileError> {
    Err(CompileError::at(line, msg))
}

impl Loader {
    fn new(entry: &Path) -> Self {
        let entry_abs = std::fs::canonicalize(entry).unwrap_or(entry.to_path_buf());
        let dir = entry_abs
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut resolver = olang::Interpreter::new();
        resolver.set_current_file(&entry_abs);
        resolver.add_project_dependencies(&dir);
        // a dependency olang.toml names that does not resolve: the `use`
        // that needs it says which and why, as under `olang run`
        if let Some(root) = olang::pkg::manifest::Manifest::find_root(&dir) {
            let opts = olang::pkg::InstallOptions {
                registry: std::env::var("OLANG_REGISTRY").ok().map(PathBuf::from),
                ..Default::default()
            };
            let (dependencies, missing) = olang::pkg::install_lenient(&root, &opts);
            resolver.set_missing_dependencies(missing.into_iter().collect());
            // the project is a package of its own name to its own files
            // (`use diff_merge` in diff-merge's examples), as `olang run`
            // maps it, unless a dependency already has that name
            if let Ok(manifest) = olang::pkg::manifest::Manifest::load(&root)
                && !dependencies.contains_key(&manifest.package.name)
            {
                resolver
                    .add_to_dependency_map(HashMap::from([(manifest.package.name, root.clone())]));
            }
        }
        // An extension is named in olang.toml by its Cargo dependency, and
        // the module it adds almost always has the same name. One
        // whose `#[olang_ext::module(name = ...)]` says otherwise is not
        // known here: its `use` fails where it runs, as before.
        let extension_modules = olang::pkg::manifest::Manifest::find_root(&dir)
            .and_then(|root| olang::ext_build::extensions(&root).ok())
            .unwrap_or_default()
            .iter()
            .map(|e| e.ident())
            .collect();
        Loader {
            mods: Vec::new(),
            by_path: HashMap::new(),
            funcs: Vec::new(),
            variants: Vec::new(),
            n_globals: 0,
            global_names: Vec::new(),
            global_modules: Vec::new(),
            resolver: std::sync::Mutex::new(resolver),
            use_files: HashMap::new(),
            parsed: HashMap::new(),
            entry_dir: dir,
            loading: HashSet::new(),
            uses: HashMap::new(),
            unsettled_uses: Vec::new(),
            olang_uses: Vec::new(),
            unlisted_wildcards: Vec::new(),
            nested_uses: HashMap::new(),
            rebound: HashMap::new(),
            read_early: HashMap::new(),
            function_runs: HashMap::new(),
            olang_first: Vec::new(),
            methods_run: HashMap::new(),
            effects: HashMap::new(),
            nested_errors: HashMap::new(),
            entry_shown: entry.display().to_string(),
            entry_source: String::new(),
            extension_modules,
            prelude: std::sync::OnceLock::new(),
        }
    }

    /// Whether `name` is a module olang itself has when this program runs:
    /// its standard library's, or one of the project's extensions.
    fn is_olang_module(&self, name: &str) -> bool {
        olang::stdlib::is_module_name(name) || self.is_native_module(name)
    }

    /// One of those that is Rust: not an embedded package (`gg`).
    fn is_native_module(&self, name: &str) -> bool {
        capabilities::is_module(name) || self.extension_modules.contains(name)
    }

    /// The module of olang's own a `use` path names: `fs` or `std.fs`.
    fn olang_module<'p>(&self, path: &'p [String]) -> Option<&'p str> {
        match path {
            [name] if self.is_olang_module(name) => Some(name),
            [std, name] if std == "std" && self.is_native_module(name) => Some(name),
            _ => None,
        }
    }

    /// The modules whose bare `use` the parser reads as one of a file
    /// (`bare_olang_uses`).
    fn unlisted_modules(&self) -> Vec<String> {
        let mut unlisted: Vec<String> = capabilities::FEATURE_MODULES
            .iter()
            .copied()
            .chain(self.extension_modules.iter().map(String::as_str))
            .filter(|m| capabilities::members(m).is_none())
            .map(String::from)
            .collect();
        // the same list in every build: a file's `tree` has it
        unlisted.sort_unstable();
        unlisted
    }

    /// The file `use dotted` names in the file `from`.
    fn use_file(&mut self, from: &Path, dotted: &str) -> Result<PathBuf, String> {
        let key = (from.to_path_buf(), dotted.to_string());
        if let Some(found) = self.use_files.get(&key) {
            return found.clone();
        }
        let resolver = self.resolver.get_mut().unwrap();
        resolver.set_current_file(from);
        let found = resolver.resolve_use_file(dotted);
        self.use_files.insert(key, found.clone());
        found
    }

    /// Parse the entry and every file its `use`s lead to, `jobs` at once,
    /// for `load` to take in its own order. Only the parsing moves: what a
    /// `use` means, the modules' order and every error are `load`'s, which
    /// parses for itself a file that is not here.
    fn parse_ahead(&mut self, entry: &Path, source: &str, jobs: usize) {
        if jobs <= 1 {
            return;
        }
        let unlisted = self.unlisted_modules();
        let entry = std::fs::canonicalize(entry).unwrap_or(entry.to_path_buf());
        let (give, jobs_given) = std::sync::mpsc::channel::<(PathBuf, Option<String>)>();
        let jobs_given = std::sync::Mutex::new(jobs_given);
        let (done, results) = std::sync::mpsc::channel::<(PathBuf, Option<ParsedModule>)>();
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                let (done, jobs_given, unlisted) = (done.clone(), &jobs_given, &unlisted);
                std::thread::Builder::new()
                    .stack_size(crate::parallel::STACK)
                    .spawn_scoped(scope, move || {
                        loop {
                            let job = jobs_given.lock().unwrap().recv();
                            let Ok((path, source)) = job else { break };
                            // a file that cannot be read, or that stops the
                            // parser, is left for `load` to meet
                            let parsed = std::panic::catch_unwind(|| {
                                let source =
                                    source.or_else(|| std::fs::read_to_string(&path).ok())?;
                                Some(parse_module(&path, &source, unlisted))
                            });
                            if done.send((path, parsed.ok().flatten())).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("a thread starts");
            }
            let mut asked = HashSet::from([entry.clone()]);
            let mut waiting = 1;
            let _ = give.send((entry, Some(source.to_string())));
            while waiting > 0 {
                let Ok((path, parsed)) = results.recv() else {
                    break;
                };
                waiting -= 1;
                let Some(parsed) = parsed else { continue };
                if let Ok(ParsedFile {
                    statements, nested, ..
                }) = &parsed
                {
                    let top = statements.iter().filter_map(|st| match unlocate(st, 0).1 {
                        Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u)) => Some(u),
                        _ => None,
                    });
                    for u in top.chain(nested.iter().flatten()) {
                        if let Some((file, source)) = self.file_ahead(&path, u)
                            && asked.insert(file.clone())
                        {
                            waiting += 1;
                            let _ = give.send((file, source));
                        }
                    }
                }
                self.parsed.insert(path, parsed);
            }
            drop(give);
        });
    }

    /// The file a `use` in `from` would load, as `resolve` finds it, and
    /// its source when olang carries it.
    fn file_ahead(&mut self, from: &Path, u: &UseDecl) -> Option<(PathBuf, Option<String>)> {
        if let [name] = u.path.as_slice()
            && let Some(source) = olang::stdlib::embedded::source(name)
        {
            return Some((
                PathBuf::from(format!("__embedded__/{name}")),
                Some(source.to_string()),
            ));
        }
        if self.olang_module(&u.path).is_some() && from.starts_with("__embedded__") {
            return None;
        }
        let file = self.use_file(from, &u.path.join(".")).ok()?;
        std::fs::canonicalize(file).ok().map(|file| (file, None))
    }

    /// The names every file starts with: the builtins and olang's modules.
    fn prelude(&self) -> &HashSet<String> {
        self.prelude.get_or_init(|| {
            let interpreter = olang::Interpreter::new();
            let known = interpreter.get_environment().get_all_variables();
            let unlisted = capabilities::FEATURE_MODULES.iter().map(|m| m.to_string());
            known
                .keys()
                .map(String::from)
                .chain(unlisted)
                .chain(self.extension_modules.iter().cloned())
                .collect()
        })
    }

    /// The names module `m`'s statements above `line` bind at its top
    /// level.
    fn bound_above(&self, m: ModId, line: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = 0;
        for st in &self.mods[m].statements {
            let (l, st) = unlocate(st, at);
            at = l;
            if line_of(at) >= line_of(line) {
                break;
            }
            match st {
                Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                    out.push(f.name.clone())
                }
                Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d)) => {
                    out.extend(pattern_names(&d.pattern))
                }
                Statement::TypeDecl(t) | Statement::ShareDecl(ShareDecl::Type(t)) => {
                    out.push(t.name.clone());
                    if let ast::TypeDefinition::Enum { variants } = &t.definition {
                        out.extend(variants.iter().map(|v| v.name.clone()));
                    }
                }
                Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u)) => {
                    // a module's `share use` binds what it lists, not the
                    // other module
                    if m == 0 || matches!(st, Statement::UseDecl(_)) {
                        out.extend(u.namespace().cloned());
                    }
                    let target = self
                        .uses
                        .get(&(m, u.path.clone()))
                        .map(|&t| &self.mods[t].shares);
                    let all = target.or(self.olang_module(&u.path).and_then(capabilities::members));
                    for item in &u.items {
                        match item.bound_name() {
                            Some(name) => out.push(name.to_string()),
                            None => out.extend(
                                all.into_iter()
                                    .flatten()
                                    .filter(|n| !n.starts_with("__"))
                                    .cloned(),
                            ),
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn global(&mut self, m: ModId, name: &str) -> GlobalId {
        self.n_globals += 1;
        self.global_modules.push(m);
        self.global_names.push(name.to_string());
        self.n_globals - 1
    }

    /// Load (once) the module at `path`; its id.
    fn load(
        &mut self,
        path: &Path,
        source: Option<String>,
        line: u32,
    ) -> Result<ModId, CompileError> {
        let abs = std::fs::canonicalize(path).unwrap_or(path.to_path_buf());
        if let Some(&m) = self.by_path.get(&abs) {
            return Ok(m);
        }
        let display = abs
            .strip_prefix(&self.entry_dir)
            .map(|p| p.display().to_string())
            .unwrap_or(abs.display().to_string());
        let parsed = match self.parsed.remove(&abs) {
            Some(parsed) => parsed,
            None => {
                let source = match source {
                    Some(s) => s,
                    None => std::fs::read_to_string(&abs)
                        .map_err(|e| CompileError::at(line, format!("{}: {e}", abs.display())))?,
                };
                parse_module(&abs, &source, &self.unlisted_modules())
            }
        };
        let ParsedFile {
            statements,
            nested,
            macros,
            tree,
            source_bytes,
        } = parsed.map_err(|e| CompileError::at(0, format!("{display}: parse error: {e}")))?;
        let id = self.mods.len();
        self.mods.push(Module {
            path: abs.clone(),
            nested,
            display: display.clone(),
            statements,
            scope: HashMap::new(),
            exports: HashMap::new(),
            shares: Vec::new(),
            macros,
            tree,
            source_bytes,
        });
        // the program's own file is no module: one that a file `use`s is
        // loaded again as one, as the run loads it
        if id != 0 {
            self.by_path.insert(abs.clone(), id);
        }
        self.loading.insert(id);
        let r = self.declare(id);
        self.loading.remove(&id);
        if self.loading.is_empty() && r.is_ok() {
            for (m, u, line) in std::mem::take(&mut self.unsettled_uses) {
                let names = self.import(m, &u, line)?;
                self.nested_uses.insert((m, u.clone()), names);
            }
        }
        r.map_err(|e| {
            if e.message.starts_with(&display) || e.message.contains(".ol: ") {
                e
            } else {
                CompileError::at(e.line, format!("{display}: {}", e.message))
            }
        })?;
        Ok(id)
    }

    /// The module's top-level names: its functions first (a function may
    /// be called before its declaration), then its bindings, types and
    /// imports in order.
    fn declare(&mut self, m: ModId) -> Result<(), CompileError> {
        let statements = self.mods[m].statements.clone();
        let mut scope: HashMap<String, Name> = HashMap::new();
        let mut exports: HashMap<String, Name> = HashMap::new();
        let mut line = 0;
        for st in &statements {
            let (l, st) = unlocate(st, line);
            line = l;
            let (decl, shared) = match st {
                Statement::FunctionDecl(f) => (f, false),
                Statement::ShareDecl(ShareDecl::Function(f)) => (f, true),
                _ => continue,
            };
            let id = self.funcs.len();
            self.funcs.push(FnInfo {
                module: m,
                decl: decl.clone(),
                line,
            });
            scope.insert(decl.name.clone(), Name::Func(id));
            if shared {
                exports.insert(decl.name.clone(), Name::Func(id));
            }
        }
        // Names first, so a cyclic import finds this module's.
        for st in &statements {
            let (_, st) = unlocate(st, 0);
            let (d, shared) = match st {
                Statement::LetDecl(d) => (d, false),
                Statement::ShareDecl(ShareDecl::Let(d)) => (d, true),
                _ => continue,
            };
            for name in pattern_names(&d.pattern) {
                let g = match scope.get(&name) {
                    Some(Name::Global(g)) => *g,
                    _ => self.global(m, &name),
                };
                scope.insert(name.clone(), Name::Global(g));
                // the run shares a plain `let x`, not a pattern's names
                if shared && matches!(d.pattern, Pattern::Identifier(_)) {
                    exports.insert(name, Name::Global(g));
                }
            }
        }
        for st in &statements {
            let (_, st) = unlocate(st, 0);
            let (t, shared) = match st {
                Statement::TypeDecl(t) => (t, false),
                Statement::ShareDecl(ShareDecl::Type(t)) => (t, true),
                _ => continue,
            };
            let mut names = vec![(t.name.clone(), Name::Interp)];
            if let ast::TypeDefinition::Enum { variants } = &t.definition {
                for v in variants {
                    names.push((v.name.clone(), Name::Variant(self.variants.len())));
                    self.variants.push(VariantInfo {
                        module: m,
                        type_name: t.name.clone(),
                        name: v.name.clone(),
                        plain: v.data.is_none(),
                    });
                }
            }
            for (n, value) in names {
                scope.insert(n.clone(), value.clone());
                if shared {
                    exports.insert(n, value);
                }
            }
        }
        self.mods[m].scope = scope.clone();
        self.mods[m].exports = exports.clone();
        line = 0;
        let mut imports: HashMap<usize, Vec<Import>> = HashMap::new();
        for (index, st) in statements.iter().enumerate() {
            let (l, st) = unlocate(st, line);
            line = l;
            let (u, shared) = match st {
                Statement::UseDecl(u) => (u, false),
                Statement::ShareDecl(ShareDecl::Use(u)) => (u, true),
                _ => continue,
            };
            let names = match self.import(m, u, line) {
                Ok(names) => names,
                // a `use` that does not resolve (a dependency olang.toml
                // names but that is not there) fails where it runs, as
                // under `olang run`; what it would bind is unknown
                Err(e) if e.message.starts_with("`use ") => {
                    self.nested_errors.insert((m, u.clone()), e.message);
                    let mut names = Vec::new();
                    if let Some(alias) = &u.alias {
                        names.push(Import {
                            name: alias.clone(),
                            value: Name::Interp,
                            asked: Asked::Listed(u.items.len()),
                        });
                    } else if u.items.is_empty() {
                        let name = u.path.last().cloned().unwrap_or_default();
                        names.push(Import {
                            name,
                            value: Name::Interp,
                            asked: Asked::Module,
                        });
                    }
                    for (place, item) in u.items.iter().enumerate() {
                        if let Some(b) = item.bound_name() {
                            let asked = Asked::Listed(place);
                            names.push(Import {
                                name: b.to_string(),
                                value: Name::Interp,
                                asked,
                            });
                        }
                    }
                    names
                }
                Err(e) => return Err(e),
            };
            if shared {
                // of two that share a name, the later one's is exported
                let after: HashSet<String> = statements[index + 1..]
                    .iter()
                    .filter_map(shared_name)
                    .collect();
                for import in &names {
                    // the other module itself is no export: it would hide
                    // what it shares under its own name
                    if import.asked != Asked::Module && !after.contains(&import.name) {
                        self.mods[m]
                            .exports
                            .insert(import.name.clone(), import.value.clone());
                    }
                }
            }
            // a module's `share use` binds what it lists where the name
            // means nothing yet (the run's `bind_reexports`)
            let names = if shared && m != 0 {
                let new =
                    |i: &Import| i.asked != Asked::Module && !self.prelude().contains(&i.name);
                names.into_iter().filter(new).collect()
            } else {
                names
            };
            // what the files loaded next, in a ring with this one, see
            for import in &names {
                self.mods[m]
                    .scope
                    .entry(import.name.clone())
                    .or_insert_with(|| import.value.clone());
            }
            imports.insert(index, names);
        }
        self.bind_top_level(m, &statements, &imports, scope);
        self.share_names(m, &statements);
        // `use` inside a function or a block: loaded here, bound where it
        // runs
        line = 0;
        let nested = self.mods[m].nested.clone();
        for (st, found) in statements.iter().zip(nested) {
            line = unlocate(st, line).0;
            for u in found {
                // one that does not resolve (a platform's module) fails
                // where it runs, as it does under `olang run`
                match self.import(m, &u, line) {
                    Ok(names) => {
                        if let Some(module) = self.olang_module(&u.path)
                            && !self.uses.contains_key(&(m, u.path.clone()))
                            && u.items.contains(&UseItem::Wildcard)
                            && capabilities::members(module).is_none()
                        {
                            self.unlisted_wildcards.push(u.clone());
                        }
                        if self
                            .uses
                            .get(&(m, u.path.clone()))
                            .is_some_and(|target| self.loading.contains(target))
                        {
                            self.unsettled_uses.push((m, u.clone(), line));
                        }
                        self.nested_uses.insert((m, u.clone()), names);
                    }
                    Err(e) => {
                        self.nested_errors.insert((m, u.clone()), e.message);
                    }
                }
            }
        }
        Ok(())
    }

    /// Say what each name of module `m`'s top level is, from its own
    /// declarations (`own`) and what its `use`s import, taken in order as
    /// the run's `bind_module_imports` takes them.
    fn bind_top_level(
        &mut self,
        m: ModId,
        statements: &[Statement],
        imports: &HashMap<usize, Vec<Import>>,
        own: HashMap<String, Name>,
    ) {
        let mut binders: HashMap<String, Vec<(usize, Binder)>> = HashMap::new();
        // the names `use`d modules have, which stay the module's where the
        // file shares one under the same name (`share let heap = heap`)
        let mut shared_again: HashSet<String> = HashSet::new();
        let mut refusals: Vec<(usize, Refusal, String)> = Vec::new();
        let last = |binders: &HashMap<String, Vec<(usize, Binder)>>, name: &str| {
            binders
                .get(name)
                .and_then(|all| all.last())
                .map(|(_, binder)| binder.clone())
        };
        for (index, st) in statements.iter().enumerate() {
            let mut bind_own = |name: &str, value: Name| {
                binders
                    .entry(name.to_string())
                    .or_default()
                    .push((index, Binder::Own(value)));
            };
            match unlocate(st, 0).1 {
                Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                    if let Some(Name::Func(id)) = own.get(&f.name) {
                        bind_own(&f.name, Name::Func(*id));
                    }
                }
                st @ (Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d))) => {
                    for name in pattern_names(&d.pattern) {
                        if let Some(Name::Global(g)) = own.get(&name) {
                            bind_own(&name, Name::Global(*g));
                        }
                    }
                    if matches!(st, Statement::ShareDecl(_))
                        && let (Pattern::Identifier(name), Some(value)) = (&d.pattern, &d.value)
                        && matches!(see_through(value), Expr::Identifier(read) if read == name)
                    {
                        shared_again.insert(name.clone());
                    }
                }
                Statement::TypeDecl(t) | Statement::ShareDecl(ShareDecl::Type(t)) => {
                    if let ast::TypeDefinition::Enum { variants } = &t.definition {
                        for v in variants {
                            if let Some(value @ Name::Variant(_)) = own.get(&v.name) {
                                bind_own(&v.name, value.clone());
                            }
                        }
                    }
                }
                st @ (Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u))) => {
                    let reexports = matches!(st, Statement::ShareDecl(_));
                    for import in imports.get(&index).into_iter().flatten() {
                        let bound = last(&binders, &import.name);
                        let binds = match import.asked {
                            _ if m != 0 && reexports => bound.is_none(),
                            Asked::Variant => true,
                            Asked::Everything => !matches!(bound, Some(Binder::Own(_))),
                            Asked::Module => {
                                let listed =
                                    u.items.iter().any(|i| i.bound_name() == Some(&import.name));
                                match bound {
                                    Some(Binder::Own(_)) => false,
                                    Some(Binder::Import(bound)) => {
                                        !listed && matches!(bound, Name::Module(_))
                                    }
                                    // olang's own names but its modules'
                                    None => self.module_name_is_free(&import.name),
                                }
                            }
                            Asked::Listed(item) => match bound {
                                Some(Binder::Own(value)) => {
                                    let refusal = Refusal {
                                        item,
                                        message: import_refused(u, item),
                                        unless_same: None,
                                    };
                                    let imported = binders[&import.name].iter().rev().find_map(
                                        |(_, b)| match b {
                                            Binder::Import(value) => Some(value.clone()),
                                            Binder::Own(_) => None,
                                        },
                                    );
                                    // only a `let` can hold an import's value
                                    let same = match (value, imported) {
                                        (Name::Global(g), Some(value)) => {
                                            Some((g, import.name.clone(), value))
                                        }
                                        _ => None,
                                    };
                                    let certain = same.is_none();
                                    refusals.push((
                                        index,
                                        Refusal {
                                            unless_same: same,
                                            ..refusal
                                        },
                                        import.name.clone(),
                                    ));
                                    if certain {
                                        break;
                                    }
                                    true
                                }
                                _ => true,
                            },
                        };
                        if binds {
                            let binder = (index, Binder::Import(import.value.clone()));
                            binders.entry(import.name.clone()).or_default().push(binder);
                        }
                    }
                }
                _ => {}
            }
        }
        for (index, refusal, _) in refusals {
            self.effects
                .entry((m, index))
                .or_default()
                .refused
                .push(refusal);
        }
        // whether a statement can run code that reads the file's names
        let runs: Vec<bool> = statements
            .iter()
            .map(|st| {
                !matches!(
                    unlocate(st, 0).1,
                    Statement::FunctionDecl(_)
                        | Statement::TypeDecl(_)
                        | Statement::ErrorTypeDecl(_)
                        | Statement::TraitDecl(_)
                        | Statement::ImplDecl(_)
                        | Statement::TestDecl(_)
                        | Statement::UseDecl(_)
                ) && !matches!(
                    unlocate(st, 0).1,
                    Statement::ShareDecl(
                        ShareDecl::Function(_)
                            | ShareDecl::Type(_)
                            | ShareDecl::Trait(_)
                            | ShareDecl::Impl(_)
                            | ShareDecl::Use(_)
                    )
                )
            })
            .collect();
        let mut scope = own.clone();
        let mut names: Vec<(String, Vec<(usize, Binder)>)> = binders.into_iter().collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        // a file's functions are there before it runs; every other name is
        // from its first binding on
        let first_bound: HashMap<&str, usize> = names
            .iter()
            .filter(|(name, _)| !matches!(own.get(name), Some(Name::Func(_))))
            .map(|(name, binders)| (name.as_str(), binders[0].0))
            .collect();
        let mut early = EarlyReads::of(statements, &runs, &first_bound);
        // read early, a name olang binds too is olang's
        early.names.retain(|name, _| {
            let olangs = self.is_olang_module(name) || self.prelude().contains(name);
            if olangs && let Some(Name::Global(g)) = own.get(name) {
                self.olang_first.push((m, *g, name.clone()));
            }
            !olangs
        });
        self.function_runs.extend(
            early
                .functions
                .into_iter()
                .map(|(name, at)| ((m, name), at)),
        );
        self.methods_run.extend(
            early
                .methods
                .into_iter()
                .map(|(statement, at)| ((m, statement), at)),
        );
        self.read_early.extend(
            early
                .names
                .iter()
                .map(|(name, at)| ((m, name.clone()), *at)),
        );
        let early = early.names;
        for (name, binders) in names {
            let values: Vec<&Name> = binders
                .iter()
                .map(|(_, b)| match b {
                    Binder::Own(value) | Binder::Import(value) => value,
                })
                .collect();
            let (first, end) = (binders[0].0, binders[binders.len() - 1].0);
            let settled = values[values.len() - 1].clone();
            // one only an import binds is in a global where code may read it
            // before the `use` has run
            let early_import =
                early.contains_key(&name) && matches!(binders[0].1, Binder::Import(_));
            if !early_import
                && (values.iter().all(|value| **value == settled)
                    || !runs[first..=end].iter().any(|runs| *runs))
            {
                scope.insert(name, settled);
                continue;
            }
            if shared_again.contains(&name)
                && let Some(module) = values.iter().find(|value| matches!(value, Name::Module(_)))
            {
                scope.insert(name, (*module).clone());
                continue;
            }
            let global = match own.get(&name) {
                Some(Name::Global(g)) => *g,
                _ => self.global(m, &name),
            };
            let function = match own.get(&name) {
                Some(Name::Func(f)) => Some(*f),
                _ => None,
            };
            let values = values
                .into_iter()
                .filter(|value| !matches!(value, Name::Global(g) if *g == global));
            let values = values.cloned().collect();
            for (index, binder) in binders {
                let (Binder::Own(value) | Binder::Import(value)) = binder;
                if !matches!(value, Name::Global(g) if g == global) {
                    self.effects.entry((m, index)).or_default().writes.push((
                        global,
                        name.clone(),
                        value,
                    ));
                }
            }
            scope.insert(name.clone(), Name::Global(global));
            self.rebound.insert(
                (m, name),
                Rebound {
                    global,
                    function,
                    values,
                },
            );
        }
        self.mods[m].scope = scope;
    }

    /// Whether a `use` binds its module under the name `name`, where the
    /// file has nothing of that name: not over a builtin.
    fn module_name_is_free(&self, name: &str) -> bool {
        self.is_olang_module(name) || !self.prelude().contains(name)
    }

    /// The variants that come with `name`, shared by module `m`, when it
    /// is an enum's type.
    fn variants_of(&self, m: ModId, name: &str) -> Vec<String> {
        for st in &self.mods[m].statements {
            match unlocate(st, 0).1 {
                Statement::ShareDecl(ShareDecl::Type(t)) if t.name == name => {
                    if let ast::TypeDefinition::Enum { variants } = &t.definition {
                        return variants.iter().map(|v| v.name.clone()).collect();
                    }
                }
                Statement::ShareDecl(ShareDecl::Use(u)) => {
                    let source = u.items.iter().find_map(|item| match item {
                        UseItem::Wildcard => Some(name),
                        item => item
                            .source_name()
                            .filter(|_| item.bound_name() == Some(name)),
                    });
                    if let (Some(source), Some(&from)) =
                        (source, self.uses.get(&(m, u.path.clone())))
                        && from != m
                        && !self.loading.contains(&from)
                    {
                        let found = self.variants_of(from, source);
                        if !found.is_empty() {
                            return found;
                        }
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }

    /// The declaration module `m` means by the type name `name`: its own
    /// (the last, should it have two), else the one it imports. `own` is
    /// false where an importer asks, which gets only what the file shares.
    fn type_named(
        &self,
        m: ModId,
        name: &str,
        own: bool,
        depth: usize,
    ) -> Option<(ModId, &ast::TypeDecl)> {
        let statements = || {
            self.mods[m]
                .statements
                .iter()
                .rev()
                .map(|st| unlocate(st, 0).1)
        };
        let declared = statements().find_map(|st| match st {
            Statement::ShareDecl(ShareDecl::Type(t)) if t.name == name => Some(t),
            Statement::TypeDecl(t) if own && t.name == name => Some(t),
            _ => None,
        });
        if let Some(declared) = declared {
            return Some((m, declared));
        }
        // files may share each other's types in a ring
        if depth > 16 {
            return None;
        }
        statements().find_map(|st| {
            let u = match st {
                Statement::UseDecl(u) if own => u,
                Statement::ShareDecl(ShareDecl::Use(u)) => u,
                _ => return None,
            };
            let from = *self.uses.get(&(m, u.path.clone()))?;
            let source = u.items.iter().find_map(|item| match item {
                UseItem::Wildcard => Some(name),
                item => item
                    .source_name()
                    .filter(|_| item.bound_name() == Some(name)),
            })?;
            self.type_named(from, source, false, depth + 1)
        })
    }

    /// List what module `m` shares, as the run's loader collects it from
    /// its statements, and take out of its exports what that is not: a
    /// `share use` of a name the other module lacks shares nothing, and
    /// raises nothing.
    fn share_names(&mut self, m: ModId, statements: &[Statement]) {
        fn add(shares: &mut Vec<String>, name: &str) {
            if !shares.iter().any(|have| have == name) {
                shares.push(name.to_string());
            }
        }
        let mut shares = Vec::new();
        let mut macros = std::mem::take(&mut self.mods[m].macros);
        // a `share use m { * }` takes m's list of them with the rest, and
        // the file's own list stands before it
        let mut inherited = Vec::new();
        for st in statements {
            let Statement::ShareDecl(shared) = unlocate(st, 0).1 else {
                continue;
            };
            match shared {
                ShareDecl::Function(f) => add(&mut shares, &f.name),
                ShareDecl::Let(d) => {
                    if let Pattern::Identifier(name) = &d.pattern {
                        add(&mut shares, name);
                    }
                }
                ShareDecl::Type(t) => {
                    add(&mut shares, &t.name);
                    if let ast::TypeDefinition::Enum { variants } = &t.definition {
                        variants.iter().for_each(|v| add(&mut shares, &v.name));
                    }
                }
                ShareDecl::Trait(_) | ShareDecl::Impl(_) => {}
                ShareDecl::Use(u) => {
                    let target = self.uses.get(&(m, u.path.clone())).map(|&t| &self.mods[t]);
                    let members = self.olang_module(&u.path).and_then(capabilities::members);
                    for item in &u.items {
                        let (Some(source), Some(bound)) = (item.source_name(), item.bound_name())
                        else {
                            let all = target.map(|t| &t.shares).or(members);
                            all.into_iter()
                                .flatten()
                                .for_each(|name| add(&mut shares, name));
                            if let Some(t) = target.filter(|t| !t.macros.is_empty()) {
                                inherited = t.macros.clone();
                            }
                            continue;
                        };
                        let has = match target {
                            Some(t) => t.has_export(source),
                            None => members.is_none_or(|all| all.iter().any(|name| name == source)),
                        };
                        if has {
                            add(&mut shares, bound);
                        } else if source == bound
                            && target.is_some_and(|t| t.macros.iter().any(|name| name == source))
                        {
                            macros.push(source.to_string());
                        }
                    }
                }
            }
        }
        if macros.is_empty() {
            macros = inherited;
        } else {
            add(&mut shares, MACROS);
        }
        let module = &mut self.mods[m];
        module
            .exports
            .retain(|name, _| shares.iter().any(|have| have == name));
        module.shares = shares;
        module.macros = macros;
    }

    /// The module a `use` names, if it is a file of the program's (a
    /// stdlib module is the interpreter's).
    fn resolve(
        &mut self,
        from: ModId,
        u: &UseDecl,
        line: u32,
    ) -> Result<Option<ModId>, CompileError> {
        let dotted = u.path.join(".");
        // a package built into olang (`use colx`): compiled from the
        // source olang carries, as the run loads it
        if u.path.len() == 1
            && let Some(src) = olang::stdlib::embedded::source(&u.path[0])
        {
            let file = PathBuf::from(format!("__embedded__/{}", u.path[0]));
            let target = self.load(&file, Some(src.to_string()), line)?;
            self.uses.insert((from, u.path.clone()), target);
            return Ok(Some(target));
        }
        let from_path = self.mods[from].path.clone();
        let olang_module = self.olang_module(&u.path).is_some();
        if olang_module && from_path.starts_with("__embedded__") {
            self.olang_uses.push(u.clone());
            return Ok(None);
        }
        let file = match self.use_file(&from_path, &dotted) {
            // a dependency's or the program's own file of that name comes
            // before olang's module, as in the run; one this compiler is
            // built without, or an extension's, is not found here
            Ok(file) if olang_module && !file.exists() => {
                self.olang_uses.push(u.clone());
                return Ok(None);
            }
            Err(e) if olang_module && e.contains("Cannot find module") => {
                self.olang_uses.push(u.clone());
                return Ok(None);
            }
            found => found.map_err(|e| CompileError::at(line, format!("`use {dotted}`: {e}")))?,
        };
        if !file.exists() {
            return err(
                line,
                format!("`use {dotted}`: a module built into olang is not compiled natively yet"),
            );
        }
        let target = self.load(&file, None, line)?;
        self.uses.insert((from, u.path.clone()), target);
        Ok(Some(target))
    }

    /// The names a `use` binds in module `m`.
    fn import(&mut self, m: ModId, u: &UseDecl, line: u32) -> Result<Vec<Import>, CompileError> {
        let mut out = Vec::new();
        let import = |name: &str, value: Name, asked: Asked| Import {
            name: name.to_string(),
            value,
            asked,
        };
        let Some(target) = self.resolve(m, u, line)? else {
            let module = u.path.last().cloned().unwrap_or_default();
            for (place, item) in u.items.iter().enumerate() {
                match (item.source_name(), item.bound_name()) {
                    (Some(source), Some(bound)) => {
                        let value = Name::Olang(module.clone(), source.to_string());
                        out.push(import(bound, value, Asked::Listed(place)));
                    }
                    // everything, but for a name that is a module's
                    _ => out.extend(
                        capabilities::members(&module)
                            .into_iter()
                            .flatten()
                            .filter(|n| !n.starts_with("__") && !self.is_olang_module(n))
                            .map(|n| {
                                import(n, Name::Olang(module.clone(), n.clone()), Asked::Everything)
                            }),
                    ),
                }
            }
            // `use str as s`: the interpreter's module, under that name
            // (`olang_names`)
            if let Some(alias) = &u.alias {
                out.push(import(alias, Name::Interp, Asked::Listed(u.items.len())));
            }
            return Ok(out);
        };
        // a file named as a module of olang's own gives the names asked
        // for; the module's name stays olang's, which is bound already
        let names_olang = u.path.len() == 1 && self.is_native_module(&u.path[0]);
        for (place, item) in u.items.iter().enumerate() {
            match item {
                UseItem::Wildcard => {
                    // `use a.b`: every export, and `b` as a namespace
                    // (but a name that is an olang module's stays so, as
                    // `plot` does after `use gg { * }`)
                    for (n, v) in self.mods[target].exports.clone() {
                        if matches!(v, Name::Module(_)) || !self.is_olang_module(&n) {
                            out.push(import(&n, v, Asked::Everything));
                        }
                    }
                }
                _ => {
                    let src = item.source_name().unwrap();
                    let bound = item.bound_name().unwrap();
                    // a `meta fn` is no value: its uses are expanded
                    if !self.mods[target].has_export(src)
                        && self.mods[target].macros.iter().any(|have| have == src)
                    {
                        continue;
                    }
                    for variant in self.variants_of(target, src) {
                        let value = self.mods[target]
                            .exports
                            .get(&variant)
                            .cloned()
                            .unwrap_or(Name::Interp);
                        out.push(import(&variant, value, Asked::Variant));
                    }
                    let v = match self.mods[target].exports.get(src) {
                        Some(v) => v.clone(),
                        // Not shared: the `use` raises where it runs
                        // (`not_shared`). What reads the name is compiled
                        // all the same.
                        None => match self.mods[target].scope.get(src) {
                            Some(v) => v.clone(),
                            None => Name::Interp,
                        },
                    };
                    out.push(import(bound, v, Asked::Listed(place)));
                }
            }
        }
        // the module under its alias or its own name, whatever is listed
        if let Some(alias) = &u.alias {
            let asked = Asked::Listed(u.items.len());
            out.push(import(alias, Name::Module(target), asked));
        } else if !names_olang && let Some(name) = u.path.last() {
            out.push(import(name, Name::Module(target), Asked::Module));
        }
        Ok(out)
    }
}

/// The name a `share` statement exports (a type's, not its variants').
fn shared_name(st: &Statement) -> Option<String> {
    match unlocate(st, 0).1 {
        Statement::ShareDecl(ShareDecl::Function(f)) => Some(f.name.clone()),
        Statement::ShareDecl(ShareDecl::Type(t)) => Some(t.name.clone()),
        Statement::ShareDecl(ShareDecl::Let(d)) => match &d.pattern {
            Pattern::Identifier(name) => Some(name.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The run's error for an import of a name that is the program's own
/// (interpreter/modules.rs `bind_module_imports`).
fn import_refused(u: &UseDecl, item: usize) -> String {
    let module = u.path.join(".");
    let (source, bound) = match u.items.get(item) {
        Some(item) => (
            item.source_name().unwrap_or_default(),
            item.bound_name().unwrap_or_default(),
        ),
        // the module's alias, bound after what is listed
        None => (module.as_str(), u.alias.as_deref().unwrap_or_default()),
    };
    let shown = if source == bound {
        source.to_string()
    } else {
        format!("{source} as {bound}")
    };
    format!(
        "importing `{shown}` would replace `{bound}`, which this program already binds \
         — an import never replaces a program's own name. Alias the import \
         (`{source} as other_name`) or rename the binding"
    )
}

/// Whether a statement binds a name in its block: the run opens a scope
/// for a block that has one (interpreter/mod.rs `statement_binds`).
fn binds_names(st: &Statement) -> bool {
    matches!(
        st,
        Statement::LetDecl(_)
            | Statement::FunctionDecl(_)
            | Statement::UseDecl(_)
            | Statement::ShareDecl(_)
    )
}

/// The name under which the run's module value keeps its `meta fn`s.
const MACROS: &str = "__macros__";

impl Module {
    /// Whether an importer can take `name` as a value.
    fn has_export(&self, name: &str) -> bool {
        !name.starts_with("__") && self.shares.iter().any(|have| have == name)
    }
}

/// The `meta fn`s a file declares, read from its text as the run's loader
/// reads them: the parser has taken them out of the program.
fn macro_names(source: &str) -> Vec<String> {
    source
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("meta fn "))
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .collect()
}

/// What parsing a file gives.
struct ParsedFile {
    statements: Vec<Statement>,
    /// For each statement, the `use`s inside its functions and blocks.
    nested: Vec<Vec<UseDecl>>,
    /// The names of its `meta fn`s.
    macros: Vec<String>,
    tree: Digest,
    source_bytes: usize,
}

/// A parsed file, or why it does not parse.
type ParsedModule = Result<ParsedFile, String>;

/// Parse the file at `path` holding `source`.
fn parse_module(path: &Path, source: &str, unlisted: &[String]) -> ParsedModule {
    // a file's macros resolve their `use`s from its folder, as the
    // run's module loader parses a module
    let dir = path.parent().filter(|_| !path.starts_with("__embedded__"));
    let (program, from_text_alone) = olang::parser::Parser::new()
        .parse_module(source, dir)
        .map_err(|e| e.to_string())?;
    let mut statements = program.statements;
    bare_olang_uses(source, &mut statements, unlisted);
    let nested = statements
        .iter()
        .map(|st| {
            let mut found = Vec::new();
            let st = unlocate(st, 0).1;
            if !matches!(
                st,
                Statement::UseDecl(_) | Statement::ShareDecl(ShareDecl::Use(_))
            ) && crate::walk::mentions(st, "UseDecl")
            {
                nested_use_decls(&serde_json::to_value(st).unwrap_or_default(), &mut found);
            }
            found
        })
        .collect();
    let mut tree = Digester::new();
    let _ = write!(tree, "{unlisted:?}{source:?}");
    if !from_text_alone {
        // a macro may be another file's, and may run any code: what it made
        // is known only by the tree
        serde_json::to_writer(&mut tree, &statements).map_err(|e| e.to_string())?;
    }
    Ok(ParsedFile {
        statements,
        nested,
        macros: macro_names(source),
        tree: tree.finish(),
        source_bytes: source.len(),
    })
}

/// A bare `use gui` names the module alone, as `use gui {}` does; a
/// bare `use` of a file takes everything the file shares. The parser
/// tells them apart by olang's module list, which here lacks the
/// modules this compiler is built without and the project's
/// extensions (`unlisted`), so a bare `use` of one is put right from the
/// source.
fn bare_olang_uses(source: &str, statements: &mut Vec<Statement>, unlisted: &[String]) {
    if !unlisted
        .iter()
        .any(|m| source.contains(&format!("use {m}")) || source.contains(&format!("use std.{m}")))
    {
        return;
    }
    let names: Vec<&str> = unlisted.iter().map(String::as_str).collect();
    let lines: Vec<&str> = source.lines().collect();
    for st in statements {
        if !crate::walk::mentions(st, "UseDecl")
            && !matches!(unlocate(st, 0).1, Statement::ShareDecl(ShareDecl::Use(_)))
        {
            continue;
        }
        let mut json = serde_json::to_value(&*st).unwrap_or_default();
        if clear_bare_uses(&mut json, &lines, &names)
            && let Ok(fixed) = serde_json::from_value(json)
        {
            *st = fixed;
        }
    }
}

/// Empty the items of each bare `use` of a module in `names` inside a
/// serialized statement, where the parser put `*`. Whether any was.
fn clear_bare_uses(v: &mut serde_json::Value, lines: &[&str], names: &[&str]) -> bool {
    let mut changed = false;
    if let Some(located) = v.get_mut("Located") {
        let at = |key: &str| located[key].as_u64().unwrap_or(0) as usize;
        let written: String = lines
            .get(at("line").wrapping_sub(1))
            .unwrap_or(&"")
            .chars()
            .skip(at("column").saturating_sub(1))
            .collect();
        let shared = located["stmt"].get("ShareDecl").is_some();
        let decl = if shared {
            located["stmt"]["ShareDecl"].get_mut("Use")
        } else {
            located["stmt"].get_mut("UseDecl")
        };
        if let Some(decl) = decl
            && let Ok(u) = serde_json::from_value::<UseDecl>(decl.clone())
            && u.items == [UseItem::Wildcard]
            && u.path
                .last()
                .is_some_and(|name| names.contains(&name.as_str()))
            && (u.path.len() == 1 || (u.path.len() == 2 && u.path[0] == "std"))
        {
            let path = u.path.last().map(String::as_str).unwrap_or_default();
            let after = written
                .split_once("use")
                .and_then(|(_, rest)| rest.split_once(path))
                .map_or("", |(_, rest)| rest);
            if !after.trim_start_matches([' ', '\t']).starts_with('{') {
                decl["items"] = serde_json::Value::Array(Vec::new());
                changed = true;
            }
        }
    }
    match v {
        serde_json::Value::Object(m) => m
            .values_mut()
            .for_each(|x| changed |= clear_bare_uses(x, lines, names)),
        serde_json::Value::Array(xs) => xs
            .iter_mut()
            .for_each(|x| changed |= clear_bare_uses(x, lines, names)),
        _ => {}
    }
    changed
}

/// Every `use` declaration inside a serialized statement.
fn nested_use_decls(v: &serde_json::Value, out: &mut Vec<UseDecl>) {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(u) = m.get("UseDecl")
                && let Ok(d) = serde_json::from_value::<UseDecl>(u.clone())
            {
                out.push(d);
            }
            for x in m.values() {
                nested_use_decls(x, out);
            }
        }
        serde_json::Value::Array(xs) => xs.iter().for_each(|x| nested_use_decls(x, out)),
        _ => {}
    }
}

pub(crate) fn pattern_names(p: &Pattern) -> Vec<String> {
    let mut out = Vec::new();
    binders(p, &mut out);
    out
}

/// The names a pattern binds, in order.
fn binders(p: &Pattern, out: &mut Vec<String>) {
    match p {
        Pattern::Identifier(n) => {
            // an uppercase name may be a unit variant (`None`); listing
            // it is harmless: the variant reads as itself
            if n != "_" && !out.contains(n) {
                out.push(n.clone())
            }
        }
        Pattern::List { patterns, rest } => {
            for q in patterns {
                binders(q, out);
            }
            if let Some(r) = rest
                && r != "_"
                && !out.contains(r)
            {
                out.push(r.clone());
            }
        }
        Pattern::Tuple(ps) => ps.iter().for_each(|q| binders(q, out)),
        Pattern::Ok(q) | Pattern::Err(q) => binders(q, out),
        Pattern::EnumVariant { patterns, .. } => patterns.iter().for_each(|q| binders(q, out)),
        Pattern::Struct { field_patterns, .. } | Pattern::AnonymousStruct { field_patterns } => {
            field_patterns.iter().for_each(|(_, q)| binders(q, out))
        }
        Pattern::Or { alternatives } => {
            if let Some(q) = alternatives.first() {
                binders(q, out)
            }
        }
        Pattern::Guarded { pattern, .. } => binders(pattern, out),
        Pattern::Rest(n) => {
            if n != "_" && !out.contains(n) {
                out.push(n.clone())
            }
        }
        Pattern::Literal(_) | Pattern::Wildcard | Pattern::Range { .. } => {}
    }
}

/// An identifier pattern the interpreter may read as a unit variant
/// (`None`, `Red`) rather than a binding.
fn is_variant_like(n: &str) -> bool {
    n.chars().next().is_some_and(|c| c.is_uppercase())
}

// --------------------------------------------------------------- codegen

/// Where a variable lives in C.
#[derive(Clone, Debug)]
enum Var {
    /// An owned C local (`lN`).
    Local(usize),
    /// A parameter, borrowed (`aN`).
    Param(usize),
    /// A captured value, borrowed (`cap[N]`).
    Cap(usize),
    /// A name a `use` in a block brought in.
    Name(Name),
    /// The same where the function has a variable of that name in an
    /// outer scope: the function itself goes on reading the variable (the
    /// run gave it a slot), and a lambda made after the `use` reads the
    /// import.
    Behind(Box<Var>, Name),
    /// A nested `fn` of the group whose code this frame is (nested fns
    /// that call themselves or each other share one capture array): its
    /// C function, called directly, or made a value when needed.
    Sibling {
        id: usize,
        arity: usize,
        required: usize,
        group: usize,
        hands: bool,
        shape: String,
    },
}

#[derive(Clone)]
struct Binding {
    var: Var,
    mutable: bool,
}

/// One C function being written.
struct Frame {
    module: ModId,
    scopes: Vec<HashMap<String, Binding>>,
    /// Captured names and the parent frame's C expression for each.
    captures: Vec<(String, String)>,
    /// The C variables (`lN`, `cap[N]`) that hold a copy of a global that
    /// may not be bound yet, 0 until it is or the function writes it.
    copies: HashMap<String, GlobalId>,
    /// A lambda's frame: names of enclosing frames are captured.
    closure: bool,
    body: String,
    n_locals: usize,
    n_temps: usize,
    /// The C ints that hold a condition's truth (`bN`).
    n_truths: usize,
    n_iters: usize,
    /// Words borrowed for one operation (never dropped).
    n_borrows: usize,
    indent: usize,
    loops: usize,
    /// `while` conditions being written: run once per iteration, so a
    /// name's one use there is not its last.
    conds: usize,
    /// For each loop being written, innermost last: the temp holding
    /// its value (Unit unless a `break` gives one).
    loop_vals: Vec<String>,
    /// The module's init function: its top-level `let`s are globals.
    top: bool,
    /// The annotations checked on entry and return: the check's C name,
    /// the C array of the arguments, and whether a return type is checked.
    checks: Option<(String, String, bool)>,
    /// How often each name is written in the function's source.
    counts: HashMap<String, usize>,
    /// Owned slots (`aN`, `lN`) and how often their name is written in
    /// the source when the one use left is the binding's last: such a use
    /// as a call's first argument hands the value over.
    expect: HashMap<String, usize>,
    /// Parameters the function owns (its callers hand them over).
    owned_params: Vec<usize>,
    /// A `par for` body: `continue` ends the iteration, `break` and
    /// `return` raise as the interpreter's do.
    par_body: bool,
    /// Code run on entry, before the body: a nested fn of the group made
    /// a value once.
    prologue: String,
    /// C run before anything can fail: a lambda taking its first
    /// argument when the caller hands it over.
    pre: String,
    /// The line the function is declared or written at.
    line: u32,
    /// Its locals' C names and olang names, in the order they were bound.
    names: Vec<(String, String)>,
    /// The locals a pattern binds.
    in_patterns: HashSet<usize>,
    /// Whether its body is a block, so an error in it is placed in it.
    has_statements: bool,
    /// Where the function starts, when its body is an expression: it has no
    /// statement to go back to after a block inside that expression.
    expression_at: Option<u32>,
    /// The last statement of such a block so far (`Gen::after_arms`).
    last_nested: Option<u32>,
    /// Whether it calls `map`, `filter` or `fold` at a file's top level
    /// (`note_top_loop`).
    top_loops: bool,
    /// C run when an error leaves the function.
    on_fail: String,
    /// The scopes (by how many are open) the run opens none for: a
    /// branch's, and those of a block that binds nothing.
    unopened: Vec<usize>,
    /// A lambda that owns its first argument when the caller hands it
    /// over (`olr_closure`'s last argument).
    hands: bool,
    /// A top-level function's calls to itself in tail position (by their
    /// argument lists): they restart the function instead of calling it,
    /// as every olang tier does, so they take no call depth.
    tail_calls: HashSet<usize>,
    self_fn: Option<FnId>,
    /// The name of the top-level function this is the body of.
    function: Option<String>,
    /// A tail call was written: the function has its `top` and `tail`
    /// labels and owns the replaced arguments (`oN`).
    restarts: bool,
    /// The places an owned parameter is handed over although its name is
    /// also read elsewhere (`handover_points`): the address of the
    /// parameter's expression as a call's first argument or the left of
    /// `+`, where every read has already run.
    handover: HashSet<usize>,
}

impl Frame {
    fn new(module: ModId, closure: bool, top: bool) -> Frame {
        Frame {
            module,
            scopes: vec![HashMap::new()],
            captures: Vec::new(),
            copies: HashMap::new(),
            closure,
            body: String::new(),
            n_locals: 0,
            n_temps: 0,
            n_truths: 0,
            n_iters: 0,
            n_borrows: 0,
            indent: 1,
            loops: 0,
            conds: 0,
            loop_vals: Vec::new(),
            checks: None,
            top,
            counts: HashMap::new(),
            expect: HashMap::new(),
            owned_params: Vec::new(),
            par_body: false,
            prologue: String::new(),
            pre: String::new(),
            line: 0,
            names: Vec::new(),
            in_patterns: HashSet::new(),
            has_statements: false,
            expression_at: None,
            last_nested: None,
            top_loops: false,
            on_fail: String::new(),
            unopened: Vec::new(),
            hands: false,
            tail_calls: HashSet::new(),
            self_fn: None,
            function: None,
            restarts: false,
            handover: HashSet::new(),
        }
    }
}

/// A value in C: an expression and whether the code holding it owns it
/// (and must drop it).
#[derive(Clone, Debug)]
struct V {
    c: String,
    owned: bool,
}

/// The kinds of ids numbered per module (`Gen::module_id`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum IdKind {
    Lambda,
    Check,
    Shape,
    Group,
}

/// Ids per module in `Gen::module_id`: a module's ids start at its number
/// times this, so they never meet another module's.
const MODULE_ID_STRIDE: usize = 1 << 24;

/// What every module's generator reads: the program, and what is known of
/// all of it before any C is written.
struct Shared<'a> {
    ld: &'a Loader,
    /// The C gets olang's lines and names (debug.rs).
    lines: bool,
    /// Typed entries of functions, by module and name (island.rs).
    islands: HashMap<(ModId, String), Vec<crate::island::Entry>>,
    island_c: Vec<String>,
    /// For each function, which parameters it owns.
    owned: Vec<Vec<bool>>,
    /// Every `type Name = ...` alias of the program, by name.
    aliases: HashMap<String, ast::TypeAnnotation>,
    /// The same as a module sees them, for one that means another alias by
    /// some name than `aliases` has.
    aliases_in: HashMap<ModId, HashMap<String, ast::TypeAnnotation>>,
    /// The struct types' names that more than one declaration has.
    shared_type_names: HashSet<String>,
    /// For each variant whose name another one has: its global.
    variant_globals: HashMap<VariantId, GlobalId>,
    /// The program's globals and those.
    n_globals: usize,
    /// The names of the program's trait and impl methods, which a call
    /// `name(v, ...)` reaches through the interpreter's dispatch.
    trait_methods: HashSet<String>,
    /// Each module's functions.
    functions: Vec<Vec<FnId>>,
    /// What each module's own file says, as the store keeps it. Empty
    /// without a store.
    facts: Vec<Facts>,
    /// Where the modules' C is kept between builds, if it is.
    store: Option<kept::Store>,
    /// How many modules' C this build made; the others' was kept.
    made: std::sync::atomic::AtomicUsize,
    /// What the store has for each module, good or not: a thread that makes
    /// the module's C takes it.
    kept: Vec<std::sync::Mutex<Option<Kept>>>,
}

/// What is known of a module from its own file alone. What the rest of the
/// program has a say in (whether its typed code is used) is not here, for
/// this is kept between builds.
#[derive(Clone)]
struct Facts {
    /// For each of its functions, in order, the parameters it owns.
    owned: Vec<Vec<bool>>,
    island: Option<crate::island::Island>,
}

impl Facts {
    fn of(ld: &Loader, m: ModId, functions: &[FnId], lines: bool) -> Facts {
        let module = &ld.mods[m];
        let path = lines.then_some(module.path.as_path());
        Facts {
            owned: functions
                .iter()
                .map(|&f| owned_params_of(&ld.funcs[f].decl))
                .collect(),
            island: islands_on()
                .then(|| crate::island::build(&module.statements, &module.display, m, path))
                .flatten(),
        }
    }
}

fn islands_on() -> bool {
    std::env::var("OLANG_AOT_ISLANDS").as_deref() != Ok("0")
}

impl<'a> Shared<'a> {
    fn new(ld: &'a Loader, lines: bool, jobs: usize, store: Option<kept::Store>) -> Self {
        let _phase = crate::times::phase("ownership and islands");
        let mut functions = vec![Vec::new(); ld.mods.len()];
        for (i, f) in ld.funcs.iter().enumerate() {
            functions[f.module].push(i);
        }
        let mut aliases = HashMap::new();
        let mut shared_aliases: HashSet<String> = HashSet::new();
        let mut struct_names: HashMap<&str, usize> = HashMap::new();
        let mut trait_methods = HashSet::new();
        for m in &ld.mods {
            for (name, target) in ast::alias_declarations(&m.statements) {
                if aliases.insert(name.clone(), target).is_some() {
                    shared_aliases.insert(name);
                }
            }
            for st in &m.statements {
                match unlocate(st, 0).1 {
                    Statement::TraitDecl(t) | Statement::ShareDecl(ShareDecl::Trait(t)) => {
                        trait_methods.extend(t.methods.iter().map(|x| x.name.clone()))
                    }
                    Statement::ImplDecl(i) | Statement::ShareDecl(ShareDecl::Impl(i)) => {
                        trait_methods.extend(i.methods.iter().map(|x| x.name.clone()))
                    }
                    Statement::TypeDecl(t) | Statement::ShareDecl(ShareDecl::Type(t))
                        if matches!(t.definition, ast::TypeDefinition::Struct { .. }) =>
                    {
                        *struct_names.entry(&t.name).or_default() += 1;
                    }
                    _ => {}
                }
            }
        }
        let shared_type_names = struct_names
            .into_iter()
            .filter(|(_, declared)| *declared > 1)
            .map(|(name, _)| name.to_string())
            .collect();
        let mut aliases_in = HashMap::new();
        if !shared_aliases.is_empty() {
            for m in 0..ld.mods.len() {
                let mut seen = aliases.clone();
                for name in &shared_aliases {
                    let found = ld.type_named(m, name, true, 0).map(|(from, _)| from);
                    let target = found.and_then(|from| {
                        ast::alias_declarations(&ld.mods[from].statements)
                            .into_iter()
                            .rfind(|(n, _)| n == name)
                    });
                    if let Some((_, target)) = target {
                        seen.insert(name.clone(), target);
                    }
                }
                aliases_in.insert(m, seen);
            }
        }
        let mut variants_named: HashMap<&str, usize> = HashMap::new();
        for v in &ld.variants {
            *variants_named.entry(&v.name).or_default() += 1;
        }
        let mut n_globals = ld.n_globals;
        let mut variant_globals = HashMap::new();
        for (id, v) in ld.variants.iter().enumerate() {
            if variants_named[v.name.as_str()] > 1 {
                variant_globals.insert(id, n_globals);
                n_globals += 1;
            }
        }
        let modules: Vec<ModId> = (0..ld.mods.len()).collect();
        let known = crate::parallel::in_order(jobs, &modules, |&m| {
            let kept = store.as_ref().and_then(|store| store.find(ld, m, lines));
            let facts = match &kept {
                Some(kept) if kept.facts.owned.len() == functions[m].len() => kept.facts.clone(),
                _ => Facts::of(ld, m, &functions[m], lines),
            };
            (facts, kept)
        });
        let mut owned = vec![Vec::new(); ld.funcs.len()];
        let mut islands = HashMap::new();
        let mut island_c = Vec::new();
        let mut kept = Vec::new();
        let mut kept_facts = Vec::new();
        for (m, (facts, found)) in known.into_iter().enumerate() {
            if store.is_some() {
                kept_facts.push(facts.clone());
            }
            for (&f, parameters) in functions[m].iter().zip(facts.owned) {
                owned[f] = parameters;
            }
            // typed code reads a global as bound
            let reads_early = ld.read_early.keys().any(|(of, _)| *of == m);
            if let Some(island) = facts.island.filter(|_| !reads_early) {
                for (name, entries) in island.entries {
                    islands.insert((m, name), entries);
                }
                island_c.push(island.c);
            }
            kept.push(std::sync::Mutex::new(found));
        }
        Shared {
            ld,
            lines,
            islands,
            island_c,
            owned,
            aliases,
            aliases_in,
            shared_type_names,
            variant_globals,
            n_globals,
            trait_methods,
            functions,
            facts: kept_facts,
            store,
            made: std::sync::atomic::AtomicUsize::new(0),
            kept,
        }
    }

    fn owned_params(&self, f: FnId) -> &[bool] {
        &self.owned[f]
    }

    /// Module `m`'s C, made.
    fn make(&self, m: ModId) -> Part {
        self.made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Gen::new(View::new(self, Some(m))).part(&[m])
    }
}

/// The C one step of a module makes (`Gen::STEPS`).
#[derive(Default)]
struct Written {
    /// Functions, with the marks `Debug` settles, or settled.
    defs: String,
    protos: String,
    statics: String,
    init: String,
    names: Vec<(String, String, ModId)>,
}

/// The C of some modules, a `Written` for each step.
struct Part {
    steps: Vec<Written>,
    /// The names made from a hash, and a digest of what each names.
    stable_names: HashMap<String, Digest>,
    /// A site names olang's `runtime` module.
    profiled: bool,
    /// The step that met a refusal.
    refused: Option<(usize, CompileError)>,
    /// What the generator asked of the program.
    asked: view::Asked,
}

/// The whole program's C, put together from its modules'.
#[derive(Default)]
struct Assembly {
    defs: String,
    protos: String,
    statics: String,
    init: String,
}

/// A module's C, its functions' marks not settled, from a generator or from
/// the store (settled for the program it was kept for).
enum Made {
    New(Part),
    Kept(Kept),
}

impl Made {
    fn part(&self) -> &Part {
        match self {
            Made::New(part) => part,
            Made::Kept(kept) => &kept.part,
        }
    }

    fn into_part(self) -> Part {
        match self {
            Made::New(part) => part,
            Made::Kept(kept) => kept.part,
        }
    }
}

impl Assembly {
    /// Each module's C, made `jobs` modules at a time, or as the store has
    /// it where that is still good.
    fn parts(shared: &Shared, jobs: usize) -> Result<Vec<Made>, CompileError> {
        let modules: Vec<ModId> = (0..shared.ld.mods.len()).collect();
        let mut parts = crate::parallel::in_order(jobs, &modules, |&m| {
            let kept = shared.kept[m].lock().unwrap().take();
            match kept.filter(|kept| kept.part.asked.still_holds(shared)) {
                Some(kept) => Made::Kept(kept),
                None => Made::New(shared.make(m)),
            }
        });
        // two keys of one hash in different modules: only a generator that
        // sees both tells them apart
        let mut named: HashMap<&str, Digest> = HashMap::new();
        let collide = parts
            .iter()
            .flat_map(|made| &made.part().stable_names)
            .any(|(name, key)| {
                named
                    .insert(name.as_str(), *key)
                    .is_some_and(|other| other != *key)
            });
        if collide {
            parts = vec![Made::New(Gen::new(View::new(shared, None)).part(&modules))];
        }
        if let Some(step) = parts
            .iter()
            .filter_map(|made| made.part().refused.as_ref().map(|r| r.0))
            .min()
        {
            let refusals = parts
                .into_iter()
                .filter_map(|made| made.into_part().refused);
            return Err(refusals
                .into_iter()
                .find(|r| r.0 == step)
                .expect("a refusal at that step")
                .1);
        }
        Ok(parts)
    }

    /// Put the modules' C together as if one generator had made them in
    /// order: a constant or site several modules use is declared and set
    /// up where the first of them has it, and the text is the same for any
    /// `jobs`. Whether the program names olang's `runtime` module.
    fn put_together(
        &mut self,
        shared: &Shared,
        parts: Vec<Made>,
        jobs: usize,
        debug: &mut Debug,
    ) -> Result<bool, CompileError> {
        for step in 0..Gen::STEPS {
            for made in &parts {
                for (c, name, module) in &made.part().steps[step].names {
                    debug.name(c.as_str(), name, *module, "");
                }
            }
        }
        let debug = &*debug;
        // one generator made the whole program: no module's C to keep
        let whole = parts.len() != shared.ld.mods.len();
        let parts: Vec<(ModId, std::sync::Mutex<Option<Made>>)> = parts
            .into_iter()
            .enumerate()
            .map(|(m, made)| (m, std::sync::Mutex::new(Some(made))))
            .collect();
        let parts = crate::parallel::in_order(jobs, &parts, |(m, made)| {
            let made = made
                .lock()
                .unwrap()
                .take()
                .expect("each part is settled once");
            kept::settle(shared, *m, made, debug, !whole)
        });
        let parts = parts
            .into_iter()
            .collect::<Result<Vec<Part>, CompileError>>()?;
        if shared.store.is_some() {
            let made = shared.made.load(std::sync::atomic::Ordering::Relaxed);
            crate::times::note(|| {
                format!("made the C of {made} of {} modules", shared.ld.mods.len())
            });
        }
        // what a module writes twice it writes once; only a name made from
        // a hash is in two modules' text
        fn take_new<'t>(text: &'t str, seen: &mut HashSet<&'t str>, out: &mut String) {
            for line in text.split_inclusive('\n') {
                if seen.insert(line) {
                    out.push_str(line);
                }
            }
        }
        let (mut protos, mut statics, mut init) = (HashSet::new(), HashSet::new(), HashSet::new());
        for step in 0..Gen::STEPS {
            for part in &parts {
                let written = &part.steps[step];
                self.defs.push_str(&written.defs);
                take_new(&written.protos, &mut protos, &mut self.protos);
                take_new(&written.statics, &mut statics, &mut self.statics);
                take_new(&written.init, &mut init, &mut self.init);
            }
        }
        Ok(parts.iter().any(|p| p.profiled))
    }

    fn program(
        mut self,
        shared: &Shared,
        units: usize,
    ) -> Result<(String, Vec<String>), CompileError> {
        let n_mods = shared.ld.mods.len();
        let files = shared.ld.mods.iter().map(|m| m.path.clone()).collect();
        let mut debug = Debug::new(shared.lines, files, RUNTIME_H).with_jobs(units);
        Self::name_program(shared, &mut debug);
        let mut protos = String::new();
        for m in 0..n_mods {
            for f in &shared.functions[m] {
                let Some(entries) = shared
                    .islands
                    .get(&(m, shared.ld.funcs[*f].decl.name.clone()))
                else {
                    continue;
                };
                for e in entries {
                    let _ = writeln!(
                        protos,
                        "extern int {}(const olv *, olv *, int32_t, uint32_t *);",
                        e.symbol
                    );
                }
            }
        }
        for (i, f) in shared.ld.funcs.iter().enumerate() {
            let params: Vec<String> = (0..f.decl.parameters.len())
                .map(|j| format!("olv a{j}"))
                .collect();
            let _ = writeln!(
                protos,
                "OL_FN olv F{i}({}); /* {} */",
                if params.is_empty() {
                    "void".into()
                } else {
                    params.join(", ")
                },
                f.decl.name
            );
        }
        for m in 0..n_mods {
            let _ = writeln!(protos, "OL_FN olv M{m}(void);");
        }
        let functions = crate::times::phase("functions to C");
        let parts = Self::parts(shared, units)?;
        drop(functions);
        let naming = crate::times::phase("lines and names");
        let profiled = self.put_together(shared, parts, units, &mut debug)?;
        drop(naming);
        let debug = debug;
        let _cutting = crate::times::phase("cut into units");
        let split = crate::split::splits(units, self.defs.len());
        // the runtime and the defines it reads: the same in every unit
        let mut out = debug.not_olang();
        if split {
            out.push_str("#define OL_UNIT 1\n");
        }
        let _ = writeln!(out, "#define OL_PROFILED {}", profiled as u8);
        out.push_str(RUNTIME_H);
        out.push('\n');
        // the program's declarations, one a line (split.rs gives each
        // unit the ones it names)
        let mut decls = String::new();
        let _ = writeln!(decls, "OL_VAR char ol_loaded[{}];", n_mods);
        let files: Vec<String> = shared
            .ld
            .mods
            .iter()
            .map(|m| c_string(&m.display))
            .collect();
        let _ = writeln!(
            decls,
            "static const char *ol_files[{}] = {{ {} }};",
            files.len(),
            files.join(", ")
        );
        let paths: Vec<String> = shared
            .ld
            .mods
            .iter()
            .map(|m| c_string(&m.path.display().to_string()))
            .collect();
        let _ = writeln!(
            decls,
            "static const char *ol_paths[{}] = {{ {} }};",
            paths.len(),
            paths.join(", ")
        );
        let globals = &shared.ld.global_names[..shared.ld.n_globals];
        for (g, name) in globals.iter().enumerate() {
            let _ = writeln!(decls, "OL_VAR olv G{g}; /* {} */", sanitize(name));
        }
        for g in shared.ld.n_globals..shared.n_globals {
            let _ = writeln!(decls, "OL_VAR olv G{g}; /* a variant */");
        }
        decls.push_str(&self.statics);
        decls.push_str(&protos);
        decls.push_str(&self.protos);
        let names = Self::olang_names(shared);
        // The setup runs as many small functions: one long one costs the
        // C compiler far more than the same lines in pieces.
        let setup = if split {
            format!("{}{names}", self.init)
        } else {
            String::new()
        };
        let mut named =
            crate::parallel::in_order(units, &[decls, setup], |c| debug.text(c.clone()))
                .into_iter();
        let (mut decls, setup) = (
            named.next().unwrap_or_default(),
            named.next().unwrap_or_default(),
        );
        let entry = c_string(&shared.ld.mods[0].path.display().to_string());
        let shown = c_string(&shared.ld.entry_shown);
        let entry_source = c_string(&shared.ld.entry_source);
        let n_mods = shared.ld.mods.len();
        let main_fn = |init: &str| {
            debug.text(format!(
                "static int ol_argc;\nstatic char **ol_argv;\nstatic int32_t *ol_depth_at(void) {{ return &ol_depth; }}\nstatic int ol_program(void) {{\n    olr_depth_at(ol_depth_at);\n    olr_init(ol_argc, (const char *const *)ol_argv, {entry}, {shown});\n    olr_program_files(ol_paths, {n_mods}, {shown}, {entry_source});\n{init}    if (!M0()) olr_die(ol_file, ol_line);\n    return 0;\n}}\nint main(int argc, char **argv) {{\n#ifdef OL_EXTENSIONS\n    olr_install_extensions();\n#endif\n    ol_argc = argc;\n    ol_argv = argv;\n    olr_exit(olr_host(ol_program));\n}}\n"
            ))
        };
        if !split {
            out.push_str(&decls);
            out.push_str(&self.defs);
            out.push_str(&debug.not_olang());
            out.push_str(&main_fn(&format!("{}{names}", self.init)));
            return Ok((out, Vec::new()));
        }
        let (mut inits, calls) = crate::split::setup_functions(&setup);
        decls.push_str(&crate::split::setup_declarations(&inits));
        for f in &mut inits {
            f.insert_str(0, &debug.not_olang());
        }
        let pieces = crate::split::definitions(&self.defs).chain(inits.iter().map(String::as_str));
        let chunks = crate::split::chunk(pieces, crate::split::unit_bytes());
        let headers = crate::split::UnitHeaders::new(&decls, &out);
        let main = main_fn(&calls);
        let mut files = Vec::with_capacity(chunks.len() + 1);
        // the first unit runs the program and defines every global
        let globals = headers.with(&main, |line| line.starts_with("OL_VAR "));
        files.push(format!("#define OL_OWNS_GLOBALS 1\n{out}{globals}{main}"));
        files.extend(crate::parallel::in_order(units, &chunks, |code| {
            format!("{out}{}{code}", headers.for_code(code))
        }));
        drop(headers);
        // the whole header, for a reader of `--emit-c`'s units
        out.push_str(&decls);
        Ok((out, files))
    }

    /// The olang names of the program's functions, their forms as values,
    /// modules' top levels and globals.
    fn name_program(shared: &Shared, debug: &mut Debug) {
        for (i, f) in shared.ld.funcs.iter().enumerate() {
            debug.name(format!("F{i}"), &f.decl.name, f.module, "");
            debug.name(format!("W{i}"), &f.decl.name, f.module, "_called");
            debug.name(format!("FV{i}"), &f.decl.name, f.module, "_value");
        }
        for m in 0..shared.ld.mods.len() {
            debug.name(format!("M{m}"), "top_level", m, "");
        }
        for (g, name) in shared.ld.global_names.iter().enumerate() {
            debug.name(format!("G{g}"), name, shared.ld.global_modules[g], "");
        }
    }

    /// The names the program takes from modules of olang's own (`use ods
    /// { col }`), given to the runtime before it runs: every interpreter
    /// knows them, as the run's environment does after the `use`.
    fn olang_names(shared: &Shared) -> String {
        let mut out = String::new();
        for (id, m) in shared.ld.mods.iter().enumerate() {
            for st in &m.statements {
                let u = match unlocate(st, 0).1 {
                    Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u))
                        if (!u.items.is_empty() || u.alias.is_some())
                            && !shared.ld.uses.contains_key(&(id, u.path.clone()))
                            && shared.ld.olang_module(&u.path).is_some() =>
                    {
                        u
                    }
                    _ => continue,
                };
                // but for one that takes a module's name (`use random
                // { random }`): compiled code reads the member through the
                // module
                let mut u = u.clone();
                u.items.retain(|item| {
                    !item
                        .bound_name()
                        .is_some_and(|n| shared.ld.is_olang_module(n))
                });
                let json = serde_json::to_string(&Statement::UseDecl(u)).unwrap();
                let _ = writeln!(out, "    (void)olr_declare({});", c_string(&json));
            }
        }
        for u in &shared.ld.unlisted_wildcards {
            let json = serde_json::to_string(&Statement::UseDecl(u.clone())).unwrap();
            let _ = writeln!(out, "    (void)olr_declare({});", c_string(&json));
        }
        out
    }
}

/// Makes the C of a module. It has no way to the rest of the program but
/// `view`, which records what it asks: that is what tells a later build
/// whether the module's kept C is still good.
struct Gen<'a> {
    view: View<'a>,
    frames: Vec<Frame>,
    /// Finished C functions.
    defs: String,
    /// Prototypes.
    protos: String,
    /// Statics for constants and interpreter names: their declarations.
    statics: String,
    /// What `main` runs before the program: sites and constants.
    init: String,
    /// Sites by their JSON: one registration for each distinct shape,
    /// and its C name.
    site_ids: HashMap<String, String>,
    /// Lambdas, checks, record shapes and nested fn groups are numbered
    /// per module (`module_id`), so an edit that adds one renumbers only
    /// its own module's and every other module's C stays the same: the
    /// build cache (lib.rs) then reuses their objects.
    module_ids: HashMap<(IdKind, ModId), usize>,
    /// The module whose traits, impls or top level is being written, for
    /// an id made outside any function's frame.
    top_module: ModId,
    /// Names made from a hash of what they name (`stable_name`), and what
    /// each names, so two keys whose hashes collide get different names.
    stable_names: HashMap<String, Digest>,
    /// The trait bounds of the nested fn `lambda_code` writes next.
    lambda_bounds: Vec<(String, Vec<String>)>,
    /// The first top-level statement of its file that may run the code
    /// being made (`Loader::function_runs`); the last of all for code that
    /// runs once every name is bound.
    runs_from: usize,
    /// The struct types registered (`struct_type`).
    struct_types: HashSet<String>,
    consts: HashMap<String, String>,
    globals_sites: HashMap<String, String>,
    line: u32,
    /// The `if` or `match` about to be written that ends its statement
    /// (`ending`), by address.
    ends: *const Expr,
    /// The olang line the C being written is for (`line_mark`): `line`,
    /// but back at the enclosing statement's once its nested ones are done.
    shown_line: u32,
    /// Olang names for the C names made here, given to `Debug` in the
    /// program's order.
    names: Vec<(String, String, ModId)>,
}

fn c_string(s: &str) -> String {
    let mut out = String::from("\"");
    for b in s.bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'?' => out.push_str("\\?"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                let _ = write!(out, "\\{:03o}", b);
            }
        }
    }
    out.push('"');
    out
}

fn ident(n: &str) -> Expr {
    Expr::Identifier(n.to_string())
}

fn operand(i: usize) -> Expr {
    ident(&format!("__e{i}"))
}

/// An expression whose evaluation runs no code of the program's that
/// could change a local: names, literals, arithmetic and comparisons of
/// those, and reads of a named list's item or record's field.
fn simple(e: &Expr) -> bool {
    match see_through(e) {
        Expr::Integer(_)
        | Expr::Float(_)
        | Expr::Boolean(_)
        | Expr::String(_)
        | Expr::Identifier(_) => true,
        Expr::BinaryOp { left, op, right } => {
            matches!(
                op,
                BinaryOp::Add
                    | BinaryOp::Subtract
                    | BinaryOp::Multiply
                    | BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::LessThan
                    | BinaryOp::LessThanEqual
                    | BinaryOp::GreaterThan
                    | BinaryOp::GreaterThanEqual
            ) && simple(left)
                && simple(right)
        }
        Expr::Index { object, index } => {
            matches!(see_through(object), Expr::Identifier(_)) && simple(index)
        }
        Expr::FieldAccess { object, .. } => matches!(see_through(object), Expr::Identifier(_)),
        _ => false,
    }
}

/// Builtins that change their first argument in place when nothing else
/// holds it, so a fresh value passed there is handed over, not shared.
const WRITES_FIRST_IN_PLACE: &[&str] = &[
    "map_set",
    "map_set_in",
    "map_update",
    "map_remove",
    "map_merge",
];

/// The builtins the runtime answers from their arguments where they lie,
/// called by their place here: `KNOWN` in the runtime (runtime/src/lib.rs)
/// has the same names in the same order.
const KNOWN_BUILTINS: &[&str] = &[
    "map_get",
    "map_has_key",
    "len",
    "first",
    "last",
    "map_set",
    "to_string",
    "__spread",
    "typeof",
    "show",
    "contains",
    "to_float",
    "max",
    "map_get_or",
    "unwrap_or",
    "map_len",
];

fn see_through(e: &Expr) -> &Expr {
    match e {
        Expr::At { expr, .. } => see_through(expr),
        other => other,
    }
}

impl<'a> Gen<'a> {
    fn new(view: View<'a>) -> Self {
        Gen {
            shown_line: 0,
            names: Vec::new(),
            view,
            frames: Vec::new(),
            defs: String::new(),
            protos: String::new(),
            statics: String::new(),
            init: String::new(),
            ends: std::ptr::null(),
            site_ids: HashMap::new(),
            module_ids: HashMap::new(),
            top_module: 0,
            stable_names: HashMap::new(),
            lambda_bounds: Vec::new(),
            runs_from: usize::MAX,
            struct_types: HashSet::new(),
            consts: HashMap::new(),
            globals_sites: HashMap::new(),
            line: 0,
        }
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T, CompileError> {
        // The entry file's line is the error's own (its Display says
        // "line N: "); another module's goes in the message after its
        // name, and only there.
        let m = self.frames.last().map(|f| f.module).unwrap_or(0);
        if m == 0 {
            return Err(CompileError::at(self.line, msg));
        }
        Err(CompileError::at(
            0,
            format!(
                "{}: line {}: {}",
                self.view.display(m),
                line_of(self.line),
                msg.into()
            ),
        ))
    }

    fn fr(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    fn module(&self) -> ModId {
        self.frames.last().unwrap().module
    }

    fn emit(&mut self, s: impl AsRef<str>) {
        let mark = line_mark(self.shown_line);
        let f = self.fr();
        f.body.push_str(&mark);
        for _ in 0..f.indent {
            f.body.push_str("    ");
        }
        f.body.push_str(s.as_ref());
        f.body.push('\n');
    }

    fn temp(&mut self) -> String {
        let f = self.fr();
        f.n_temps += 1;
        format!("t{}", f.n_temps - 1)
    }

    fn local(&mut self) -> usize {
        let f = self.fr();
        f.n_locals += 1;
        f.n_locals - 1
    }

    /// The next id of this kind in the current module.
    fn module_id(&mut self, kind: IdKind) -> usize {
        let m = self
            .frames
            .last()
            .map(|f| f.module)
            .unwrap_or(self.top_module);
        let n = self.module_ids.entry((kind, m)).or_insert(0);
        *n += 1;
        m * MODULE_ID_STRIDE + *n - 1
    }

    /// A C name for `key`: `prefix` and a hash of the key, the same in
    /// every build whatever else the program holds.
    fn stable_name(&mut self, prefix: &str, key: &str) -> String {
        let digest = Digest::of_bytes(key.as_bytes());
        let mut salt = 0u64;
        loop {
            let hash = crate::fnv64(key.as_bytes()) ^ salt.wrapping_mul(0x9e3779b97f4a7c15);
            let name = format!("{prefix}{hash:016x}");
            match self.stable_names.get(&name) {
                Some(named) if *named == digest => return name,
                Some(_) => salt += 1,
                None => {
                    self.stable_names.insert(name.clone(), digest);
                    return name;
                }
            }
        }
    }

    /// A site: an expression (free names `__e0`..) the interpreter
    /// evaluates; the C variable holding its number, named by the
    /// expression so the name stays when other code changes.
    fn site(&mut self, e: &Expr, arity: usize) -> String {
        let json = serde_json::to_string(e).expect("an expression serializes");
        if let Some(name) = self.site_ids.get(&json) {
            return name.clone();
        }
        let name = self.stable_name("site", &json);
        self.site_ids.insert(json.clone(), name.clone());
        let _ = writeln!(self.statics, "OL_VAR int64_t {name};");
        let _ = writeln!(
            self.init,
            "    {name} = olr_site({}, {arity});",
            c_string(&json)
        );
        name
    }

    /// The annotation checks of a function or lambda (`name`, its
    /// parameters, its return type), or None when it declares none.
    #[allow(clippy::too_many_arguments)]
    fn annotation_checks(
        &mut self,
        name: &str,
        parameters: &[ast::Parameter],
        type_params: &[String],
        bounds: &[(String, Vec<String>)],
        ret: Option<&ast::TypeAnnotation>,
        args: String,
    ) -> Option<(String, String, bool)> {
        let any_param = parameters.iter().any(|p| p.type_annotation.is_some());
        if !any_param && ret.is_none() {
            return None;
        }
        let parameters: Vec<ast::Parameter> = parameters
            .iter()
            .map(|p| ast::Parameter {
                type_annotation: p.type_annotation.as_ref().map(|a| self.resolve_aliases(a)),
                ..p.clone()
            })
            .collect();
        let ret = ret.map(|a| self.resolve_aliases(a));
        let json = serde_json::json!({
            "name": name,
            "params": parameters,
            "tparams": type_params,
            "bounds": bounds,
            "ret": ret,
        })
        .to_string();
        let id = self.module_id(IdKind::Check);
        let _ = writeln!(self.statics, "OL_VAR int64_t ck{id};");
        let _ = writeln!(self.init, "    ck{id} = olr_checks({});", c_string(&json));
        let n = parameters.len();
        let ret = ret.is_some();
        let args = if any_param {
            format!("{args}, {n}")
        } else {
            "NULL, 0".to_string()
        };
        Some((format!("ck{id}"), args, ret))
    }

    /// An annotation with the program's aliases replaced by what they
    /// name, as the interpreter checks it.
    fn resolve_aliases(&mut self, a: &ast::TypeAnnotation) -> ast::TypeAnnotation {
        self.view.resolve_aliases(a, self.module())
    }

    /// `let x: T = v`: the value checked against `T` before it is bound,
    /// failing with the interpreter's own error.
    fn check_let(&mut self, d: &ast::LetDecl, v: &V) {
        let Some(ann) = &d.type_annotation else {
            return;
        };
        let ann = self.resolve_aliases(ann);
        // the interpreter names a destructured binding `value`
        let name = match &d.pattern {
            Pattern::Identifier(n) => n.clone(),
            _ => "value".to_string(),
        };
        let param = ast::Parameter {
            name: name.clone(),
            type_annotation: Some(ann.clone()),
            default_value: None,
        };
        let json = serde_json::json!({ "name": "let", "params": [param], "tparams": [], "bounds": [], "ret": null }).to_string();
        let id = self.module_id(IdKind::Check);
        let _ = writeln!(self.statics, "OL_VAR int64_t ck{id};");
        let _ = writeln!(self.init, "    ck{id} = olr_checks({});", c_string(&json));
        let site = self.site(
            &Expr::Block(vec![
                Statement::LetDecl(ast::LetDecl {
                    pattern: Pattern::Identifier(name),
                    type_annotation: Some(ann),
                    value: Some(operand(0)),
                    name_span: None,
                    mutable: false,
                }),
                Statement::Expression(Expr::Tuple(Vec::new().into())),
            ]),
            1,
        );
        self.emit(format!(
            "if (!olr_check_value(ck{id}, {site}, {})) goto fail;",
            v.c
        ));
    }

    /// An immortal constant: `init` is the C expression making it.
    fn constant(&mut self, key: String, make: String) -> String {
        if let Some(c) = self.consts.get(&key) {
            return c.clone();
        }
        // named by its key: numbering in order of use would rename every
        // later constant when an edit adds one
        let name = self.stable_name("k", &key);
        let _ = writeln!(self.statics, "OL_VAR olv {name};");
        let _ = writeln!(self.init, "    {name} = {make};");
        self.consts.insert(key, name.clone());
        name
    }

    fn str_const(&mut self, s: &str) -> String {
        self.constant(
            format!("s:{s}"),
            format!("olr_str((const uint8_t *){}, {})", c_string(s), s.len()),
        )
    }

    /// A value the interpreter knows by this expression (a builtin, a
    /// module member, a type or variant), fetched once.
    fn interp_value(&mut self, e: &Expr) -> String {
        let key = serde_json::to_string(e).unwrap();
        // a name nothing binds: the error is certain, and so is the hint
        // the run gives with it here
        let read = match e {
            Expr::FieldAccess { object, .. } => see_through(object),
            e => e,
        };
        let hint = match read {
            Expr::Identifier(name) | Expr::LocalRef { name, .. } => {
                self.undefined_hint(name).map(|hint| (name, hint))
            }
            _ => None,
        };
        let failed = match hint {
            Some((name, hint)) => format!(
                "{{ olr_hint({}, {}); goto fail; }}",
                c_string(name),
                c_string(&hint)
            ),
            None => "goto fail;".to_string(),
        };
        if let Some(c) = self.globals_sites.get(&key).cloned() {
            let id = &c[1..];
            self.emit(format!("if (!kg{id}()) {failed}"));
            return c;
        }
        let site = self.site(e, 0);
        let name = self.stable_name("k", &format!("global:{key}"));
        let id = name[1..].to_string();
        let _ = writeln!(self.statics, "OL_VAR olv {name};");
        // fetched at first use: a type is declared as its module runs.
        // Threads (`par for`, spawned tasks) may race to fetch it: the
        // first store wins and a loser drops its copy.
        let getter = format!("kg{id}");
        let _ = writeln!(
            self.protos,
            "static olv {getter}(void) {{ olv v = __atomic_load_n(&{name}, __ATOMIC_ACQUIRE); if (v) return v; \
             olv n = olr_global({site}); if (!n) return 0; \
             if (__atomic_compare_exchange_n(&{name}, &v, n, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) return n; \
             OLV_DROP(n); return v; }}"
        );
        self.globals_sites.insert(key, name.clone());
        self.emit(format!("if (!{getter}()) {failed}"));
        name
    }

    /// The hint `olang run` gives with the error for `name`, read here and
    /// bound by nothing (interpreter/mod.rs `undefined_hint`): that the
    /// program binds it, in a module's function, else the nearest names of
    /// the innermost scope alone. None for a name that is bound, or is
    /// near none. Worked out here, so only the error's path carries it.
    fn undefined_hint(&mut self, name: &str) -> Option<String> {
        let m = self.module();
        if name.starts_with("__")
            || self.view.in_scope(m, name.to_string()).is_some()
            || self.view.in_prelude(name.to_string())
            || olang::stdlib::embedded::is_auto(name)
        {
            return None;
        }
        let frame = self.frames.last()?;
        if m != 0 && !frame.top && self.view.in_scope(0, name.to_string()).is_some() {
            return Some(format!(
                "'{name}' is the program's: a module doesn't see the program's names — pass it in as an argument, or move it into a module and `use` it"
            ));
        }
        self.near_hint(name)
    }

    /// Whether the code being made may run before the statement that binds
    /// the top-level name `name` of module `m`.
    fn may_be_unbound(&self, m: ModId, name: &str) -> bool {
        self.view
            .read_early(m, name.to_string())
            .is_some_and(|bound| bound >= self.runs_from)
    }

    /// The names bound where `name` is read that are nearly it, as a hint.
    fn near_hint(&self, name: &str) -> Option<String> {
        let m = self.module();
        let frame = self.frames.last()?;
        let innermost = (1..=frame.scopes.len())
            .rev()
            .find(|depth| !frame.unopened.contains(depth))
            .unwrap_or(1);
        let mut names: HashSet<String> = frame.scopes[innermost - 1..]
            .iter()
            .flat_map(|scope| scope.keys().cloned())
            .collect();
        if innermost == 1 && frame.top {
            names.extend(self.view.bound_above(m, self.line));
            names.extend(self.view.prelude_names());
        } else if innermost == 1 {
            // a call's scope has the function's own name, and a module's
            // function all its file knows
            names.extend(frame.function.clone());
            if m != 0 {
                let mut known = self.view.scope_names(m);
                known.retain(|n| !self.may_be_unbound(m, n));
                names.extend(known);
                names.extend(self.view.prelude_names());
            }
        }
        names.remove(name);
        let max_distance = (name.chars().count() / 3).clamp(1, 3);
        let mut near: Vec<(usize, String)> = names
            .into_iter()
            .map(|n| {
                (
                    olang::interpreter::IntuitiveErrorFormatter::levenshtein_distance(name, &n),
                    n,
                )
            })
            .filter(|(distance, _)| *distance <= max_distance)
            .collect();
        near.sort();
        near.truncate(3);
        let near: Vec<String> = near.into_iter().map(|(_, n)| n).collect();
        (!near.is_empty()).then(|| format!("did you mean: {}?", near.join(", ")))
    }

    fn check(&mut self, c: &str) {
        self.emit(format!("if (!{c}) goto fail;"));
    }

    /// The value as one the caller owns.
    fn own(&mut self, v: V) -> String {
        if v.owned {
            if v.c.starts_with('t') {
                // the temp hands its value over
                return format!("ol_take(&{})", v.c);
            }
            return v.c;
        }
        format!("OLV_DUP({})", v.c)
    }

    fn release(&mut self, v: &V) {
        if v.owned && v.c.starts_with('t') {
            self.emit(format!("OLV_DROP({}); {} = 0;", v.c, v.c));
        }
    }

    /// Put a C expression that yields an owned value (0 on error) in a
    /// fresh temp, checked.
    fn call_into(&mut self, c: String) -> V {
        let t = self.temp();
        self.emit(format!("{t} = {c};"));
        self.check(&t);
        V { c: t, owned: true }
    }

    /// An expression its statement ends with: nothing after it can fail,
    /// so a block that it is, or that an arm of it is, has no place to go
    /// back to. The next statement sets its own, and an enclosing block
    /// goes back at its end.
    fn ending(&mut self, e: &Expr) -> Result<V, CompileError> {
        let mut bare = e;
        while let Expr::At { expr, .. } = bare {
            bare = expr;
        }
        match bare {
            Expr::Block(_) => {
                let line = std::mem::replace(&mut self.line, 0);
                let v = self.ex(bare);
                self.line = line;
                v
            }
            Expr::If { .. } | Expr::Match { .. } => {
                self.ends = bare;
                let v = self.ex(bare);
                // no address outlives its expression here: another one,
                // made where it was, would be taken for it
                self.ends = std::ptr::null();
                v
            }
            _ => self.ex(e),
        }
    }

    /// Whether `e`, an `if` or `match` about to be written, is the one
    /// that ends its statement. Asked once: what is written inside it is
    /// another.
    fn ends_statement(&mut self, e: &Expr) -> bool {
        std::ptr::eq(std::mem::replace(&mut self.ends, std::ptr::null()), e)
    }

    /// An `if`'s or `match`'s arm, of one that ends its statement or not.
    fn arm(&mut self, e: &Expr, ends: bool) -> Result<V, CompileError> {
        if ends { self.ending(e) } else { self.ex(e) }
    }

    /// An `if` or `match` has been made and more of its expression follows.
    /// The run places that at the last statement written in the arms,
    /// whichever arm it took (see `Frame::expression_at`).
    fn after_arms(&mut self) {
        let line = self.line;
        if self.fr().expression_at == Some(line)
            && let Some(last) = self.fr().last_nested.take()
        {
            let m = self.module();
            self.emit(format!("OL_AT({m}, {});", c_place(last)));
        }
    }

    /// A function's block is in no statement of its own: nothing to go
    /// back to at its end (the return gives the caller's place back).
    fn enter_body(&mut self, body: &Expr) {
        if matches!(body, Expr::Block(_)) {
            self.fr().has_statements = true;
            self.line = 0;
        } else {
            let line = self.line;
            self.fr().expression_at = Some(line);
        }
    }

    fn at(&mut self, line: u32) {
        if line == 0 {
            return;
        }
        self.line = line;
        self.shown_line = line;
        let m = self.module();
        self.emit(format!("OL_AT({m}, {});", c_place(line)));
    }

    // ------------------------------------------------------------ program

    /// The steps a module's C is made in: its functions, then its top
    /// level.
    const STEPS: usize = 2;

    /// Make the C of `modules`, every one's first step before any one's
    /// second.
    fn part(mut self, modules: &[ModId]) -> Part {
        let mut steps = Vec::with_capacity(Self::STEPS);
        let mut refused = None;
        for step in 0..Self::STEPS {
            let made = modules.iter().try_for_each(|&m| match step {
                0 => self
                    .view
                    .own_functions(m)
                    .into_iter()
                    .try_for_each(|i| self.function(i)),
                _ => self.module_init(m),
            });
            if let Err(e) = made {
                refused = Some((step, e));
                break;
            }
            steps.push(Written {
                defs: std::mem::take(&mut self.defs),
                protos: std::mem::take(&mut self.protos),
                statics: std::mem::take(&mut self.statics),
                init: std::mem::take(&mut self.init),
                names: std::mem::take(&mut self.names),
            });
        }
        let profiled = self
            .site_ids
            .keys()
            .any(|j| j.contains(r#"{"Identifier":"runtime"}"#));
        Part {
            steps,
            stable_names: self.stable_names,
            profiled,
            refused,
            asked: self.view.asked(),
        }
    }

    /// A trait or an impl at a file's top level, given to the runtime
    /// where it stands: each method body (a trait's default too) is
    /// compiled, and the interpreter is given the declaration with each
    /// body a call of the compiled one, so a method call dispatches as
    /// `olang run`'s does and runs native code. The parameters keep their
    /// annotations and defaults, which the interpreter checks and fills in.
    fn trait_or_impl(&mut self, st: &Statement) -> Result<(), CompileError> {
        let m = self.module();
        let mut names = Vec::new();
        let decl = match st {
            Statement::TraitDecl(t) | Statement::ShareDecl(ShareDecl::Trait(t)) => {
                let mut t = t.clone();
                for method in &mut t.methods {
                    if let Some(body) = &method.default_body {
                        let shown = format!("{}.{}", t.name, method.name);
                        let call =
                            self.method_code(m, &shown, &method.parameters, body, &mut names)?;
                        method.default_body = Some(call);
                    }
                }
                Statement::TraitDecl(t)
            }
            Statement::ImplDecl(i) | Statement::ShareDecl(ShareDecl::Impl(i)) => {
                let mut i = i.clone();
                for method in &mut i.methods {
                    let shown = format!("{}.{}", i.type_name, method.name);
                    method.body =
                        self.method_code(m, &shown, &method.parameters, &method.body, &mut names)?;
                }
                Statement::ImplDecl(i)
            }
            _ => return Ok(()),
        };
        let json = c_string(&serde_json::to_string(&decl).unwrap());
        if names.is_empty() {
            self.check(&format!("olr_declare({json})"));
        } else {
            let keys: Vec<String> = names.iter().map(|(n, _)| c_string(n)).collect();
            let vals: Vec<String> = names.iter().map(|(_, k)| k.clone()).collect();
            self.check(&format!(
                "olr_declare_with({json}, (const char *[]){{ {} }}, (olv[]){{ {} }}, {})",
                keys.join(", "),
                vals.join(", "),
                names.len()
            ));
        }
        Ok(())
    }

    /// A type at a file's top level, declared where it stands: above it
    /// the name is unknown, and below it the name means this type until a
    /// statement that runs later declares another by it, in any file.
    fn type_decl(&mut self, st: &Statement) {
        let t = match st {
            Statement::TypeDecl(t) | Statement::ShareDecl(ShareDecl::Type(t)) => t,
            _ => {
                let json = serde_json::to_string(st).unwrap();
                return self.check(&format!("olr_declare({})", c_string(&json)));
            }
        };
        let t = self.without_aliases(t, self.module());
        if self.struct_is_shared(&t) {
            let ty = self.struct_type(&t);
            self.check(&format!("olr_declare_type({ty})"));
        } else {
            let json = serde_json::to_string(&Statement::TypeDecl(t.clone())).unwrap();
            self.check(&format!("olr_declare({})", c_string(&json)));
        }
        let ast::TypeDefinition::Enum { variants } = &t.definition else {
            return;
        };
        for v in variants {
            if let Some(g) =
                self.view
                    .declared_variant_global(self.module(), t.name.clone(), v.name.clone())
            {
                let arity = v.data.as_ref().map_or(-1, |data| data.len() as i64);
                self.emit(format!(
                    "OLV_DROP(G{g}); G{g} = olr_variant({}, {}, {arity});",
                    c_string(&t.name),
                    c_string(&v.name)
                ));
            }
        }
    }

    /// The type with the aliases its fields name replaced by what they
    /// mean in its file, `m`, whichever file the interpreter saw last.
    fn without_aliases(&self, t: &ast::TypeDecl, m: ModId) -> ast::TypeDecl {
        let mut t = t.clone();
        if let ast::TypeDefinition::Struct { fields } = &mut t.definition {
            for field in fields {
                field.field_type = self.view.resolve_aliases(&field.field_type, m);
            }
        }
        t
    }

    /// Whether `t` is a struct whose name another declaration has too.
    fn struct_is_shared(&self, t: &ast::TypeDecl) -> bool {
        matches!(t.definition, ast::TypeDefinition::Struct { .. })
            && self.view.is_shared_type_name(t.name.clone())
    }

    /// The C variable of a struct type registered with the runtime, for
    /// literals that name it and not the last of its name.
    fn struct_type(&mut self, t: &ast::TypeDecl) -> String {
        let json = serde_json::to_string(&Statement::TypeDecl(t.clone())).unwrap();
        let name = self.stable_name("ty", &json);
        let declaration = format!("OL_VAR int64_t {name};\n");
        if !self.struct_types.insert(name.clone()) {
            return name;
        }
        self.statics.push_str(&declaration);
        let _ = writeln!(self.init, "    {name} = olr_type({});", c_string(&json));
        name
    }

    /// `T { .. }` where the program has several structs `T`: of the one
    /// this file means, when its fields are the literal's. Otherwise it is
    /// of the last declared, as any literal is.
    fn own_struct(&mut self, literal: &ast::StructLiteral) -> Result<Option<V>, CompileError> {
        // the program's own file goes by the last declaration that ran
        if self.module() == 0 || !self.view.is_shared_type_name(literal.type_name.clone()) {
            return Ok(None);
        }
        let Some((from, t)) = self
            .view
            .type_named(self.module(), literal.type_name.clone())
        else {
            return Ok(None);
        };
        let ast::TypeDefinition::Struct { fields } = &t.definition else {
            return Ok(None);
        };
        let fits = fields.len() == literal.fields.len()
            && fields
                .iter()
                .all(|f| literal.fields.iter().any(|given| given.name == f.name));
        if !fits || literal.fields.is_empty() {
            return Ok(None);
        }
        let t = self.without_aliases(&t, from);
        let ty = self.struct_type(&t);
        let vals = self.ex_all(literal.fields.iter().map(|f| &f.value))?;
        let shape = Expr::StructLiteral(ast::StructLiteral {
            type_name: literal.type_name.clone(),
            fields: literal
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| FieldValue {
                    name: f.name.clone(),
                    value: operand(i),
                })
                .collect(),
        });
        let site = self.site(&shape, vals.len());
        let arr = self.array(&vals);
        let t = self.temp();
        self.emit(format!(
            "{t} = olr_struct({ty}, {site}, {arr}, {});",
            vals.len()
        ));
        self.close_array(&arr);
        self.check(&t);
        for v in &vals {
            self.release(v);
        }
        Ok(Some(V { c: t, owned: true }))
    }

    /// A method's body compiled as a function of its parameters, made a
    /// value at start-up; the call of it (by the name pushed to `names`)
    /// that stands for the body in the interpreter's declaration.
    fn method_code(
        &mut self,
        m: ModId,
        shown: &str,
        parameters: &[ast::Parameter],
        body: &Expr,
        names: &mut Vec<(String, String)>,
    ) -> Result<Expr, CompileError> {
        let id = self.module_id(IdKind::Lambda);
        let plain: Vec<ast::Parameter> = parameters
            .iter()
            .map(|p| ast::Parameter {
                name: p.name.clone(),
                type_annotation: None,
                default_value: None,
            })
            .collect();
        self.lambda_code(
            id,
            Frame::new(m, false, false),
            &plain,
            body,
            shown,
            None,
            &[],
        )?;
        let n = plain.len();
        let hands = lambda_hands(&plain, body) as i32;
        let k = self.constant(
            format!("method:{id}"),
            format!(
                "olr_closure(L{id}, NULL, 0, {n}, {n}, {hands}, {})",
                c_string(&shape_of(None, &plain))
            ),
        );
        let name = format!("__aotm{id}");
        names.push((name.clone(), k));
        Ok(Expr::Call {
            callee: Box::new(ident(&name)),
            arguments: parameters
                .iter()
                .map(|p| Argument::Positional(ident(&p.name)))
                .collect(),
        })
    }

    fn function(&mut self, i: FnId) -> Result<(), CompileError> {
        let f = self.view.own_function(i);
        let decl = f.decl.clone();
        let module = f.module;
        self.line = f.line;
        self.runs_from = self
            .view
            .function_runs(module, decl.name.clone())
            .unwrap_or(usize::MAX);
        if !decl.type_params.is_empty() {
            // generic parameters only name kinds; boxed code ignores them
        }
        self.frames.push(Frame::new(module, false, false));
        self.shown_line = self.line;
        self.fr().line = self.line;
        self.fr().counts = name_counts(&decl.body);
        self.fr().function = Some(decl.name.clone());
        let view::Signature { owned, hands, .. } = self.view.signature(i);
        let n = decl.parameters.len();
        if n > 0 && decl.parameters.iter().all(|p| p.default_value.is_none()) {
            let mut calls = HashSet::new();
            tail_self_calls(&decl.body, &decl.name, n, &mut calls);
            self.fr().tail_calls = calls;
            self.fr().self_fn = Some(i);
        }
        let arg_words: Vec<String> = (0..n).map(|j| format!("a{j}")).collect();
        let args = if n == 0 {
            "NULL".to_string()
        } else {
            format!("(olv[]){{ {} }}", arg_words.join(", "))
        };
        let checks = self.annotation_checks(
            &decl.name,
            &decl.parameters,
            &decl.type_params,
            &decl.type_param_bounds,
            decl.return_type.as_ref(),
            args,
        );
        self.fr().checks = checks;
        let mut prologue = Vec::new();
        for (j, p) in decl.parameters.iter().enumerate() {
            if owned[j] && p.default_value.is_none() {
                let mut points = Vec::new();
                if handover_points(&p.name, &decl.body, &mut points) {
                    self.fr().handover.extend(points);
                }
            }
        }
        for (j, p) in decl.parameters.iter().enumerate() {
            if owned[j] {
                self.fr().owned_params.push(j);
            }
            match &p.default_value {
                None => {
                    self.fr().scopes[0].insert(
                        p.name.clone(),
                        Binding {
                            var: Var::Param(j),
                            mutable: false,
                        },
                    );
                    if owned[j] {
                        self.fr().expect.insert(format!("a{j}"), 1);
                    }
                }
                Some(d) => {
                    // a parameter with a default is a local: the default
                    // runs in the callee when the argument is missing
                    let l = self.local();
                    self.emit(format!("if (a{j} == OLV_MISSING) {{"));
                    self.fr().indent += 1;
                    let v = self.ex(d)?;
                    let o = self.own(v);
                    self.emit(format!("l{l} = {o};"));
                    self.fr().indent -= 1;
                    if owned[j] {
                        self.emit(format!("}} else {{ l{l} = a{j}; a{j} = 0; }}"));
                        self.fr().expect.insert(format!("l{l}"), 1);
                    } else {
                        self.emit(format!("}} else l{l} = OLV_DUP(a{j});"));
                    }
                    self.fr().scopes[0].insert(
                        p.name.clone(),
                        Binding {
                            var: Var::Local(l),
                            mutable: false,
                        },
                    );
                    prologue.push(l);
                }
            }
        }
        // typed code first, when its kinds are these arguments'
        if n > 0
            && decl.parameters.iter().all(|p| p.default_value.is_none())
            && let Some(entries) = self.view.island(module, decl.name.clone())
        {
            let words: Vec<String> = (0..n).map(|j| format!("a{j}")).collect();
            let offer = crate::island::offer(
                &entries,
                &format!("(olv[]){{ {} }}", words.join(", ")),
                module,
            );
            self.emit(offer);
        }
        self.copy_assigned(&decl.body)?;
        self.enter_body(&decl.body);
        let v = self.ex(&decl.body)?;
        let o = self.own(v);
        self.emit(format!("r = {o};"));
        let frame = self.frames.pop().unwrap();
        let params: Vec<String> = (0..n).map(|j| format!("olv a{j}")).collect();
        let sig = format!(
            "OL_FN olv F{i}({})",
            if params.is_empty() {
                "void".into()
            } else {
                params.join(", ")
            }
        );
        self.finish(&sig, &frame, &decl.name);
        // the function as a value: a trampoline the runtime can call
        // a first parameter the function owns is taken as it is when the
        // runtime hands it over (a fold's accumulator), else copied
        let args: Vec<String> = (0..n)
            .map(|j| {
                if j == 0 && hands {
                    "(n & OL_HAND0) ? args[0] : OLV_DUP(args[0])".to_string()
                } else if owned[j] {
                    format!("OLV_DUP(args[{j}])")
                } else {
                    format!("args[{j}]")
                }
            })
            .collect();
        self.defs.push_str(&function_mark(module, f.line, &[]));
        let _ = writeln!(
            self.defs,
            "OL_FN olv W{i}(const olv *cap, const olv *args, size_t n) {{ (void)cap; (void)n; return F{i}({}); }}",
            args.join(", ")
        );
        let _ = writeln!(self.statics, "OL_VAR olv FV{i};");
        let _ = writeln!(
            self.protos,
            "OL_FN olv W{i}(const olv *cap, const olv *args, size_t n);"
        );
        Ok(())
    }

    /// The olang names of a function's C names: what it binds, its
    /// parameters and captures, and the C's own names moved out of their
    /// way.
    fn local_names(&self, f: &Frame) -> Vec<(String, String)> {
        let mut names = f.names.clone();
        let mut entry: Vec<(String, String)> = f.scopes[0]
            .iter()
            .filter_map(|(name, b)| match b.var {
                Var::Local(l) => Some((format!("l{l}"), name.clone())),
                Var::Param(p) => Some((format!("a{p}"), name.clone())),
                _ => None,
            })
            .filter(|(c, _)| !names.iter().any(|(named, _)| named == c))
            .collect();
        entry.sort();
        names.splice(0..0, entry);
        names.extend(
            f.captures
                .iter()
                .enumerate()
                .map(|(i, (name, _))| (format!("cv{i}"), name.clone())),
        );
        for (c, name) in [
            ("r", "ol_result"),
            ("n", "ol_count"),
            ("args", "ol_args"),
            ("cap", "ol_captured"),
        ] {
            names.push((c.to_string(), name.to_string()));
        }
        names
    }

    /// Wrap a frame's body as a C function.
    fn finish(&mut self, sig: &str, f: &Frame, name: &str) {
        let mut out = function_mark(f.module, f.line, &self.local_names(f));
        let _ = writeln!(out, "{sig} {{ /* {} */", sanitize(name));
        out.push_str("    olv r = 0;\n");
        for l in 0..f.n_locals {
            let _ = writeln!(out, "    olv l{l} = 0;");
        }
        // The temps are one array whose address goes to `ol_drops`, so the
        // C compiler leaves them in memory. As variables of their own they
        // are values it has to bring together at `fail`, and it writes
        // every one of them out before each jump there.
        if f.n_temps > 0 {
            let _ = writeln!(out, "    olv t_[{}] = {{0}};", f.n_temps);
        }
        for k in 0..f.n_iters {
            let _ = writeln!(out, "    OlIter *i{k} = 0;");
        }
        for b in 0..f.n_borrows {
            let _ = writeln!(out, "    olv bw{b} = 0;");
        }
        // While the profiler runs (`runtime.heap_start`,
        // `runtime.profile_start`) a function's frame is on its shadow
        // stack, as the run's are, so samples and heap sites name it. Only
        // the `runtime` module starts the profiler in a binary: a program
        // that never names it compiles none of this (OL_PROFILED 0).
        let profiled = !f.top;
        if profiled {
            out.push_str("    int pf_ = 0;\n");
        }
        let n_params = f
            .self_fn
            .map_or(0, |i| self.view.signature(i).parameters.len());
        if f.restarts {
            for j in 0..n_params {
                let _ = writeln!(out, "    olv o{j} = 0;");
            }
        }
        out.push_str(&f.pre);
        if self.view.lines() {
            // what the function captured, under names a debugger can print
            for i in 0..f.captures.len() {
                let _ = writeln!(out, "    olv cv{i} = cap[{i}];");
            }
        }
        // the caller's line, given back on a normal return: an error later
        // in the caller's statement names the caller's line, not the
        // last line this function ran
        if !f.top {
            out.push_str("    uint32_t sl_ = ol_line, sf_ = ol_file;\n");
        }
        // a file's top level is no call: the run counts none for it
        if !f.top {
            out.push_str("    if (++ol_depth > OL_MAX_DEPTH) { ol_depth_error(); goto fail; }\n");
        }
        if profiled {
            let label = if name == "lambda" { "<lambda>" } else { name };
            let _ = writeln!(
                out,
                "    pf_ = OL_PROFILED ? olr_frame_push({}, {}) : 0;",
                c_string(label),
                f.module
            );
        }
        if f.restarts {
            out.push_str("top:\n");
        }
        // a stop asked of this thread is seen at each call and loop step
        out.push_str("    if (!olr_poll()) goto fail;\n");
        if let Some((ck, args, _)) = &f.checks {
            let _ = writeln!(out, "    if (!olr_check_args({ck}, {args})) goto fail;");
        }
        out.push_str(&f.prologue);
        out.push_str(&crate::debug::temps_in_array(&f.body, f.n_temps));
        if f.restarts {
            // a tail call: what this run held goes, the arguments stay
            out.push_str("    goto done;\ntail:\n");
            for l in 0..f.n_locals {
                let _ = writeln!(out, "    OLV_DROP(l{l}); l{l} = 0;");
            }
            if f.n_temps > 0 {
                let _ = writeln!(out, "    ol_drops(t_, {});", f.n_temps);
            }
            for k in 0..f.n_iters {
                let _ = writeln!(out, "    olr_iter_free(i{k}); i{k} = 0;");
            }
            out.push_str("    goto top;\n");
        }
        out.push_str("    goto done;\nfail:\n");
        out.push_str(&f.on_fail);
        // An error leaving a function notes its frame, as the run's call
        // stack lists it; a module's top level is no frame.
        if !f.top {
            let label = if name == "lambda" { "<lambda>" } else { name };
            let label = if f.module == 0 {
                label.to_string()
            } else {
                format!("{label} ({})", self.view.display(f.module))
            };
            // whether the error is placed in this function, or at the
            // statement that called it: `any` and its like drop the latter
            // (`olr_note_frame`)
            let inside = if f.has_statements {
                "1"
            } else if f.body.contains("OL_AT(") {
                "ol_line != sl_ || ol_file != sf_"
            } else {
                "0"
            };
            let (file, declared) = (f.module, line_of(f.line));
            let _ = writeln!(
                out,
                "    olr_note_place(ol_line, ol_file, sl_, sf_, {file}, {declared}, {});",
                f.has_statements as i32
            );
            let _ = writeln!(
                out,
                "    olr_note_frame({}, ol_depth, {inside});",
                c_string(&label)
            );
        }
        out.push_str("    r = 0;\ndone:\n");
        if let Some((ck, _, true)) = &f.checks {
            let _ = writeln!(
                out,
                "    if (r && !olr_check_ret({ck}, r)) {{ OLV_DROP(r); r = 0; }}"
            );
        }
        if !f.top {
            out.push_str("    ol_depth--;\n");
            out.push_str("    if (r) { ol_line = sl_; ol_file = sf_; }\n");
        }
        if profiled {
            out.push_str("    if (__builtin_expect(pf_, 0)) olr_frame_pop();\n");
        }
        for j in &f.owned_params {
            let _ = writeln!(out, "    OLV_DROP(a{j});");
        }
        for l in 0..f.n_locals {
            let _ = writeln!(out, "    OLV_DROP(l{l});");
        }
        if f.restarts {
            for j in 0..n_params {
                let _ = writeln!(out, "    OLV_DROP(o{j});");
            }
        }
        if f.n_temps > 0 {
            let _ = writeln!(out, "    ol_drops(t_, {});", f.n_temps);
        }
        for k in 0..f.n_iters {
            let _ = writeln!(out, "    olr_iter_free(i{k});");
        }
        out.push_str("    return r;\n}\n");
        self.defs.push_str(&out);
    }

    fn module_init(&mut self, m: ModId) -> Result<(), CompileError> {
        self.frames.push(Frame::new(m, false, true));
        self.shown_line = 1;
        self.fr().line = 1;
        if m != 0 {
            self.emit(format!("if (ol_loaded[{m}]) {{"));
            self.emit(format!(
                "    if (ol_loaded[{m}] == OL_LOADED || olr_load_again({m})) r = OLV_UNIT;"
            ));
            self.emit("    goto done;");
            self.emit("}");
            self.emit(format!("ol_loaded[{m}] = OL_LOADING; olr_load_begin({m});"));
        }
        self.early_bindings(m);
        let mut statements = self.view.statements(m);
        if m == 0
            && let Some(e) = scope_error(statements)
        {
            // `olang run` checks scoping and mutability over the whole
            // file before it runs a statement: the program only raises
            self.at(e.line);
            self.raise(&e.message);
            statements = &[];
        }
        let mut line = 0;
        for (index, st) in statements.iter().enumerate() {
            let (l, s) = unlocate(st, line);
            line = l;
            self.at(line);
            self.runs_from = match s {
                Statement::ImplDecl(_)
                | Statement::TraitDecl(_)
                | Statement::ShareDecl(ShareDecl::Impl(_) | ShareDecl::Trait(_)) => {
                    self.view.methods_run(m, index).unwrap_or(usize::MAX)
                }
                _ => index,
            };
            let effect = self.view.effect(m, index);
            match s {
                Statement::FunctionDecl(_)
                | Statement::ShareDecl(ShareDecl::Function(_))
                | Statement::TestDecl(_) => {}
                Statement::TypeDecl(_)
                | Statement::ErrorTypeDecl(_)
                | Statement::ShareDecl(ShareDecl::Type(_)) => self.type_decl(s),
                Statement::TraitDecl(_)
                | Statement::ImplDecl(_)
                | Statement::ShareDecl(ShareDecl::Trait(_))
                | Statement::ShareDecl(ShareDecl::Impl(_)) => self.trait_or_impl(s)?,
                Statement::UseDecl(u) | Statement::ShareDecl(ShareDecl::Use(u)) => {
                    self.use_decl(u, matches!(s, Statement::ShareDecl(_)), &effect.refused)?;
                    if let Some(msg) = self.view.use_error(m, u.clone()) {
                        let msg = msg.split(": ").skip(1).collect::<Vec<_>>().join(": ");
                        let msg = msg
                            .strip_prefix("Runtime error: ")
                            .unwrap_or(&msg)
                            .to_string();
                        self.raise_unresolved(u, &msg);
                    }
                }
                Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d)) => {
                    self.top_let(d)?;
                }
                other => {
                    let v = self.stmt(other, false)?;
                    self.release(&v);
                }
            }
            for (g, name, value) in &effect.writes {
                let v = self.name_value(value, name);
                let o = self.own(v);
                self.emit(format!("{{ olv n_ = {o}; OLV_DROP(G{g}); G{g} = n_; }}"));
            }
        }
        self.emit("r = OLV_UNIT;");
        if m != 0 {
            self.emit(format!("ol_loaded[{m}] = OL_LOADED; olr_load_end();"));
        }
        let mut frame = self.frames.pop().unwrap();
        if frame.top_loops {
            frame.pre.push_str("    uint32_t tl_ = 0;\n");
            let _ = writeln!(
                frame.on_fail,
                "    if (olr_over_range()) {{ ol_line = tl_; ol_file = {m}; }}"
            );
        }
        if m != 0 {
            // a module that failed is not loaded: its next `use` runs it
            // again
            let _ = writeln!(frame.on_fail, "    ol_loaded[{m}] = 0; olr_load_end();");
            self.place_at_importer(m, statements, &mut frame);
        }
        let disp = self.view.display(m);
        self.finish(&format!("OL_FN olv M{m}(void)"), &frame, &disp);
        Ok(())
    }

    /// What the names a file binds more than once are before its first
    /// statement: its function of that name, or olang's.
    fn early_bindings(&mut self, m: ModId) {
        for (g, name, function) in self.view.bound_on_entry(m) {
            let value = match function {
                Some(f) => Name::Func(f),
                None if self.view.in_prelude(name.clone())
                    || self.view.is_olang_module(name.clone()) =>
                {
                    Name::Interp
                }
                None => continue,
            };
            let v = self.name_value(&value, &name);
            let o = self.own(v);
            self.emit(format!("OLV_DROP(G{g}); G{g} = {o};"));
        }
    }

    /// The run places an error of a module's own `use`, `share let` or
    /// other `share` at the `use` that loaded the module, for it runs
    /// those without noting their place.
    fn place_at_importer(&self, m: ModId, statements: &[Statement], frame: &mut Frame) {
        let mut line = 0;
        let mut unplaced: Vec<String> = Vec::new();
        for st in statements {
            let (l, st) = unlocate(st, line);
            line = l;
            if matches!(
                st,
                Statement::UseDecl(_) | Statement::ShareDecl(ShareDecl::Use(_) | ShareDecl::Let(_))
            ) {
                unplaced.push(format!("case {}:", c_place(line)));
            }
        }
        unplaced.sort();
        unplaced.dedup();
        if unplaced.is_empty() {
            return;
        }
        frame
            .pre
            .push_str("    uint32_t ul_ = ol_line, uf_ = ol_file;\n");
        let _ = writeln!(
            frame.on_fail,
            "    if (ol_file == {m}) switch (ol_line) {{ {} ol_line = ul_; ol_file = uf_; }}",
            unplaced.join(" ")
        );
    }

    fn use_decl(
        &mut self,
        u: &UseDecl,
        shared: bool,
        refused: &[Refusal],
    ) -> Result<(), CompileError> {
        // the module the loader found: run here, as the run does
        if let Some(target) = self.use_target(u) {
            self.emit(format!("if (!M{target}()) goto fail;"));
            // the module's own statements left their place
            self.at(self.line);
        }
        // a module's `share use` raises nothing for a name that is not
        // there: whoever imports it is told
        if shared && self.module() != 0 {
            return Ok(());
        }
        let importer = self.importer();
        let missing = self.not_shared(u);
        // the items in order, then the module's alias, as the run binds them
        for item in 0..=u.items.len() {
            for refusal in refused.iter().filter(|refusal| refusal.item == item) {
                let when = match &refusal.unless_same {
                    Some((g, name, value)) => {
                        let v = self.name_value(value, name);
                        format!("if (!olr_same_binding(ol_g(G{g}), {})) ", v.c)
                    }
                    None => String::new(),
                };
                self.emit(format!(
                    "{when}{{ olr_raise({}); goto fail; }}",
                    c_string(&refusal.message)
                ));
            }
            for (_, missing, when) in missing.iter().filter(|(place, ..)| *place == item) {
                self.emit(format!(
                    "{when}{{ olr_raise_not_shared({}, {importer}); goto fail; }}",
                    c_string(missing)
                ));
            }
        }
        if self.may_lack(u) {
            // run once where it stands, for the error the run raises there
            let json = c_string(&serde_json::to_string(&Statement::UseDecl(u.clone())).unwrap());
            let done = self.stable_name("use", &json);
            if !self.statics.contains(&format!("int64_t {done};")) {
                let _ = writeln!(self.statics, "OL_VAR int64_t {done};");
            }
            self.emit(format!(
                "if (!{done}) {{ if (!olr_use({json}, {importer})) goto fail; {done} = 1; }}"
            ));
        }
        Ok(())
    }

    /// What the file a `use` runs in is called in its error, in C; NULL:
    /// the entry.
    fn importer(&self) -> String {
        match self.module() {
            m if m != 0 && self.frames.last().is_some_and(|f| f.top) => {
                c_string(&self.view.path(m).display().to_string())
            }
            _ => "0".to_string(),
        }
    }

    /// Raise the error of a `use` that does not resolve: for a module that
    /// is nowhere, the run's, with the places it searched.
    fn raise_unresolved(&mut self, u: &UseDecl, msg: &str) {
        if !msg.starts_with("Cannot find module") {
            return self.raise(msg);
        }
        let json = serde_json::to_string(&Statement::UseDecl(u.clone())).unwrap();
        let path = c_string(&self.view.path(self.module()).display().to_string());
        self.emit(format!(
            "olr_raise_no_module({}, {path}, {}); goto fail;",
            c_string(&json),
            c_string(msg)
        ));
    }

    /// The names a `use` of one of the program's files lists that the file
    /// does not share, up to the first that is certain: each as its place
    /// in the list, its error's parts in JSON (`olr_raise_not_shared`) and
    /// the C condition to raise it under. The condition is empty but for a name the file
    /// takes from a module of olang's that this compiler is built without,
    /// which only the running program can look up.
    fn not_shared(&self, u: &UseDecl) -> Vec<(usize, String, String)> {
        let mut out = Vec::new();
        let Some(target) = self.use_target(u) else {
            return out;
        };
        if self.view.path(target).starts_with("__embedded__") {
            return out;
        }
        for (place, name) in u
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| Some((i, item.source_name()?)))
        {
            let when = if self.view.has_export(target, name.to_string()) {
                match self.view.export(target, name.to_string()) {
                    Some(Name::Olang(module, member))
                        if capabilities::members(&module).is_none() =>
                    {
                        format!(
                            "if (!olr_has_member({}, {})) ",
                            c_string(&module),
                            c_string(&member)
                        )
                    }
                    _ => continue,
                }
            } else if self.view.has_macro(target, name.to_string()) {
                continue;
            } else {
                String::new()
            };
            let shares: Vec<String> = self
                .view
                .shares(target)
                .into_iter()
                .filter(|have| have != name || when.is_empty())
                .collect();
            let suggestions = olang::interpreter::IntuitiveErrorFormatter::default()
                .generate_suggestions(name, &shares);
            let parts =
                serde_json::json!([name, u.path.join("."), shares, suggestions]).to_string();
            let certain = when.is_empty();
            out.push((place, parts, when));
            if certain {
                break;
            }
        }
        out
    }

    /// Whether a `use` of a module of olang's own lists a name that the
    /// module does not have, or may not, as far as this compiler knows.
    fn may_lack(&self, u: &UseDecl) -> bool {
        let mut names = u.items.iter().filter_map(|item| item.source_name());
        if let Some(target) = self.use_target(u) {
            // a package built into olang, compiled from its source; a file
            // of the program's is not the interpreter's to load
            // (`not_shared`)
            return self.view.path(target).starts_with("__embedded__")
                && names.any(|n| self.view.export(target, n.to_string()).is_none());
        }
        let Some(module) = self.view.olang_module(u.path.clone()) else {
            return false;
        };
        let members = capabilities::members(&module);
        names.any(|n| !members.is_some_and(|m| m.iter().any(|have| have == n)))
    }

    /// The module a `use` loaded (none for a stdlib module).
    fn use_target(&self, u: &UseDecl) -> Option<ModId> {
        self.view.use_target(self.module(), u.path.clone())
    }

    /// The global a module's top-level `let` binds. A shared one that
    /// takes the name of a module it `use`s (`use heap` then
    /// `share let heap = heap`, as collections.ol does) is the export;
    /// the module keeps the name for itself.
    fn let_global(&self, m: ModId, name: &str) -> Option<GlobalId> {
        match self.view.in_scope(m, name.to_string()) {
            Some(Name::Global(g)) => Some(g),
            _ => match self.view.export(m, name.to_string()) {
                Some(Name::Global(g)) => Some(g),
                _ => None,
            },
        }
    }

    fn top_let(&mut self, d: &ast::LetDecl) -> Result<(), CompileError> {
        // `let x` binds Unit
        let v = match &d.value {
            // a lambda that calls itself by the name it gets has that name
            Some(value)
                if let (
                    Pattern::Identifier(name),
                    Expr::Lambda {
                        parameters,
                        body,
                        return_type,
                        ..
                    },
                ) = (&d.pattern, see_through(value))
                    && !parameters.iter().any(|p| &p.name == name)
                    && identifiers(body).contains(name) =>
            {
                self.lambda(parameters, body, name, return_type.as_ref(), &[])?
            }
            Some(value) => self.ex(value)?,
            None => unit(),
        };
        self.check_let(d, &v);
        let m = self.module();
        match &d.pattern {
            Pattern::Identifier(name) => {
                let Some(g) = self.let_global(m, name) else {
                    return self.err(format!("`{name}` is not a global"));
                };
                let o = self.own(v);
                self.emit(format!("OLV_DROP(G{g}); G{g} = {o};"));
            }
            Pattern::Wildcard => self.release(&v),
            p => {
                // destructure through the interpreter, into the globals
                let names = pattern_names(p);
                let list = self.match_pattern(p, &v)?;
                self.emit(format!(
                    "if ({list} == OLV_UNIT) {{ olr_raise_nomatch(); goto fail; }}"
                ));
                for (i, n) in names.iter().enumerate() {
                    let Some(g) = self.let_global(m, n) else {
                        return self.err(format!("`{n}` is not a global"));
                    };
                    self.emit(format!("OLV_DROP(G{g}); G{g} = olr_list_get({list}, {i});"));
                }
                self.emit(format!("OLV_DROP({list}); {list} = 0;"));
                self.release(&v);
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ names

    fn lookup(&mut self, name: &str) -> Option<(String, bool)> {
        let top = self.frames.len() - 1;
        self.lookup_in(top, name)
    }

    fn lookup_in(&mut self, k: usize, name: &str) -> Option<(String, bool)> {
        for si in (0..self.frames[k].scopes.len()).rev() {
            if let Some(b) = self.frames[k].scopes[si].get(name).cloned() {
                let var = match b.var {
                    Var::Behind(..) if k + 1 != self.frames.len() => return None,
                    Var::Behind(variable, _) => *variable,
                    var => var,
                };
                let c = match var {
                    Var::Local(l) => format!("l{l}"),
                    Var::Param(p) => format!("a{p}"),
                    Var::Cap(c) => format!("cap[{c}]"),
                    Var::Name(_) | Var::Behind(..) => return None,
                    Var::Sibling {
                        id,
                        arity,
                        required,
                        group,
                        hands,
                        shape,
                    } => {
                        // made a value once, on entry, and read as a local
                        let f = &mut self.frames[k];
                        let l = f.n_locals;
                        f.n_locals += 1;
                        let _ = writeln!(
                            f.prologue,
                            "    l{l} = olr_closure(L{id}, cap, NC{group}, {arity}, {required}, {}, {}); if (!l{l}) goto fail;",
                            hands as i32,
                            c_string(&shape)
                        );
                        f.scopes[si].insert(
                            name.to_string(),
                            Binding {
                                var: Var::Local(l),
                                mutable: false,
                            },
                        );
                        format!("l{l}")
                    }
                };
                return Some((c, b.mutable));
            }
        }
        if k == 0 || !self.frames[k].closure {
            return None;
        }
        let (outer, _) = self.lookup_in(k - 1, name)?;
        let copy_of = self.frames[k - 1].copies.get(&outer).copied();
        let f = &mut self.frames[k];
        let i = f.captures.len();
        f.captures.push((name.to_string(), outer));
        if let Some(g) = copy_of {
            f.copies.insert(format!("cap[{i}]"), g);
        }
        f.scopes[0].insert(
            name.to_string(),
            Binding {
                var: Var::Cap(i),
                mutable: false,
            },
        );
        Some((format!("cap[{i}]"), false))
    }

    /// The nested fn of this frame's group that `name` is here, if it is
    /// one: its C function, arity and required count.
    fn sibling(&self, name: &str) -> Option<(usize, usize, usize)> {
        for s in self.frames.last()?.scopes.iter().rev() {
            if let Some(b) = s.get(name) {
                return match b.var {
                    Var::Sibling {
                        id,
                        arity,
                        required,
                        ..
                    } => Some((id, arity, required)),
                    _ => None,
                };
            }
        }
        None
    }

    fn top_name(&self, name: &str) -> Option<Name> {
        for (k, f) in self.frames.iter().enumerate().rev() {
            for s in f.scopes.iter().rev() {
                match s.get(name) {
                    Some(Binding {
                        var: Var::Name(n), ..
                    }) => return Some(n.clone()),
                    Some(Binding {
                        var: Var::Behind(_, n),
                        ..
                    }) if k + 1 != self.frames.len() => return Some(n.clone()),
                    Some(_) => return None,
                    None => {}
                }
            }
        }
        self.view.in_scope(self.module(), name.to_string())
    }

    /// A read of a name.
    fn read(&mut self, name: &str) -> Result<V, CompileError> {
        if let Some((c, _)) = self.lookup(name) {
            let Some(&g) = self.fr().copies.get(&c) else {
                return Ok(V { c, owned: false });
            };
            // never written here: the name is still the global's
            self.raise_if_unbound(&format!("!{c} && !G{g}"), name);
            return Ok(V {
                c: format!("({c} ? {c} : ol_g(G{g}))"),
                owned: false,
            });
        }
        match self.top_name(name) {
            Some(Name::Global(g)) => Ok(self.global_value(g, name)),
            // a module's top level, above the function's declaration, when
            // olang has a module of that name: the run has not declared
            // the function yet, so the name is still olang's (gg.ol's
            // `let native = plot`)
            Some(Name::Func(f))
                if self.frames.last().is_some_and(|fr| fr.top)
                    && self.view.is_olang_module(name.to_string())
                    && self.view.signature(f).module == self.module()
                    && line_of(self.view.function_line(f)) > line_of(self.line) =>
            {
                Ok(V {
                    c: self.interp_value(&ident(name)),
                    owned: false,
                })
            }
            Some(Name::Func(f)) => Ok(V {
                c: self.fn_value(f),
                owned: false,
            }),
            Some(Name::Module(m)) => Ok(self.module_value(m, 0)),
            Some(Name::Olang(module, member)) => Ok(self.olang_member(&module, &member)),
            Some(Name::Variant(id)) => Ok(self.variant_value(id, name)),
            Some(Name::Interp) | None => Ok(V {
                c: self.interp_value(&ident(name)),
                owned: false,
            }),
        }
    }

    /// A variant, read as `name`. One whose name another enum's has too is
    /// in a global that its declaration writes; any other the interpreter
    /// knows by its name.
    fn variant_value(&mut self, id: VariantId, name: &str) -> V {
        let Some(g) = self.view.variant_global(id) else {
            return V {
                c: self.interp_value(&ident(&self.view.variant(id).name)),
                owned: false,
            };
        };
        self.emit(format!(
            "if (!G{g}) {{ olr_raise_unbound({}); goto fail; }}",
            c_string(name)
        ));
        V {
            c: format!("G{g}"),
            owned: false,
        }
    }

    /// What a top-level name stands for, as a value.
    fn name_value(&mut self, value: &Name, name: &str) -> V {
        match value {
            Name::Global(g) => V {
                c: format!("ol_g(G{g})"),
                owned: false,
            },
            Name::Func(f) => V {
                c: self.fn_value(*f),
                owned: false,
            },
            Name::Module(m) => self.module_value(*m, 0),
            Name::Olang(module, member) => self.olang_member(module, member),
            Name::Variant(id) => self.variant_value(*id, name),
            Name::Interp => V {
                c: self.interp_value(&ident(name)),
                owned: false,
            },
        }
    }

    /// A global of this file, read as `name`. One that an import binds
    /// first is an undefined name until then.
    fn global_value(&mut self, g: GlobalId, name: &str) -> V {
        if self.is_read_early(g, name) {
            self.raise_if_unbound(&format!("!G{g}"), name);
        }
        V {
            c: format!("ol_g(G{g})"),
            owned: false,
        }
    }

    /// Whether the code being made may read global `g`, as `name`, before
    /// it is bound.
    fn is_read_early(&self, g: GlobalId, name: &str) -> bool {
        self.view.is_rebound(self.module(), name.to_string(), g)
            || self.may_be_unbound(self.module(), name)
    }

    fn raise_if_unbound(&mut self, unbound: &str, name: &str) {
        // the run looks for near names where the program's top level
        // called from
        let hint = match self.near_hint(name) {
            Some(hint) => format!(
                " if (ol_depth <= 1) olr_hint({}, {});",
                c_string(name),
                c_string(&hint)
            ),
            None => String::new(),
        };
        self.emit(format!(
            "if ({unbound}) {{ olr_raise_unbound({});{hint} goto fail; }}",
            c_string(name)
        ));
    }

    /// A member of one of olang's own modules (`fs.read_file`).
    fn olang_member(&mut self, module: &str, member: &str) -> V {
        let e = Expr::FieldAccess {
            object: Box::new(ident(module)),
            field: member.to_string(),
        };
        V {
            c: self.interp_value(&e),
            owned: false,
        }
    }

    /// A module as a value: the interpreter's `Module` struct of what it
    /// shares (its functions, bindings and the modules it brought in).
    fn module_value(&mut self, m: ModId, depth: usize) -> V {
        let mut keys = Vec::new();
        let mut vals = Vec::new();
        for (k, n) in self.view.exports(m) {
            let v = match n {
                Name::Func(f) => V {
                    c: self.fn_value(f),
                    owned: false,
                },
                Name::Global(g) => V {
                    c: format!("ol_g(G{g})"),
                    owned: false,
                },
                Name::Module(t) if t != m && depth < 4 => self.module_value(t, depth + 1),
                Name::Olang(module, member) => self.olang_member(&module, &member),
                _ => continue,
            };
            keys.push(k);
            vals.push(v);
        }
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        self.keyed("olr_module", &keys, &vals)
    }

    fn fn_value(&mut self, f: FnId) -> String {
        let view::Signature {
            name,
            parameters,
            hands,
            ..
        } = self.view.signature(f);
        let arity = parameters.len();
        let required = parameters
            .iter()
            .filter(|(_, has_default)| !has_default)
            .count();
        let hands = hands as i32;
        let shape = c_string(&shape(
            Some(&name),
            parameters.iter().map(|(parameter, _)| parameter.as_str()),
        ));
        format!("ol_fnv(&FV{f}, W{f}, {arity}, {required}, {hands}, {shape})")
    }

    // ------------------------------------------------------- statements

    #[allow(clippy::only_used_in_recursion)] // a caller says what it means
    fn stmt(&mut self, st: &Statement, used: bool) -> Result<V, CompileError> {
        match st {
            Statement::Located { line, column, stmt } => {
                let at = place(*line, *column);
                self.at(at);
                let v = self.stmt(stmt, used);
                // what ends the statement is its own, not the last nested
                // one's
                self.shown_line = at;
                v
            }
            Statement::Expression(e) => self.ending(e),
            Statement::LetDecl(d) => {
                self.let_decl(d)?;
                Ok(unit())
            }
            Statement::FunctionDecl(f) => {
                self.nested_fn(f)?;
                Ok(unit())
            }
            Statement::UseDecl(u) => {
                let imports = self.view.nested_use(self.module(), u.clone());
                let refused = self.refused_here(u, &imports);
                self.use_decl(u, false, refused.as_slice())?;
                if let Some(msg) = self.view.use_error(self.module(), u.clone()) {
                    let msg = msg.split(": ").skip(1).collect::<Vec<_>>().join(": ");
                    let msg = msg
                        .strip_prefix("Runtime error: ")
                        .unwrap_or(&msg)
                        .to_string();
                    self.raise_unresolved(u, &msg);
                }
                for import in imports {
                    self.bind_import(import);
                }
                Ok(unit())
            }
            Statement::TestDecl(_) => Ok(unit()),
            Statement::TypeDecl(_) | Statement::ErrorTypeDecl(_) => Ok(unit()),
            Statement::ShareDecl(_) => {
                self.err("`share` inside a block is not compiled natively yet")
            }
            Statement::TraitDecl(_) => self.err("a trait is not compiled natively yet"),
            Statement::ImplDecl(_) => self.err("an `impl` is not compiled natively yet"),
            Statement::MetaFnDecl { .. } => self.err("a `meta fn` is not compiled natively yet"),
            Statement::DecoratedDecl { .. } => {
                self.err("a decorated declaration is not compiled natively yet")
            }
        }
    }

    /// Whether the block being written binds `name` itself, above here.
    fn bound_here(&self, name: &str) -> bool {
        let here = self
            .frames
            .last()
            .and_then(|f| f.scopes.last())
            .and_then(|scope| scope.get(name));
        here.is_some_and(|b| !matches!(b.var, Var::Name(_) | Var::Behind(..)))
    }

    /// The first item of a `use` in a block that names what the block
    /// already binds.
    fn refused_here(&self, u: &UseDecl, imports: &[Import]) -> Vec<Refusal> {
        imports
            .iter()
            .filter(|import| self.bound_here(&import.name))
            .find_map(|import| match import.asked {
                Asked::Listed(item) => Some(Refusal {
                    item,
                    message: import_refused(u, item),
                    unless_same: None,
                }),
                _ => None,
            })
            .into_iter()
            .collect()
    }

    /// Bind what a `use` in a block imports, in the block.
    fn bind_import(&mut self, import: Import) {
        let Import { name, value, asked } = import;
        let kept = match asked {
            Asked::Listed(_) | Asked::Variant => false,
            Asked::Everything => self.bound_here(&name),
            Asked::Module => {
                self.lookup(&name).is_some()
                    || self.top_name(&name).is_some()
                    || !self.view.module_name_is_free(name.clone())
            }
        };
        if kept {
            return;
        }
        let variable = self
            .frames
            .last()
            .filter(|f| !f.top)
            .and_then(|f| f.scopes.iter().rev().find_map(|scope| scope.get(&name)))
            .and_then(|b| match &b.var {
                Var::Behind(variable, _) => Some((variable.clone(), b.mutable)),
                // the run gives a pattern's names no slot
                Var::Local(l)
                    if self
                        .frames
                        .last()
                        .is_some_and(|f| f.in_patterns.contains(l)) =>
                {
                    None
                }
                var @ (Var::Local(_) | Var::Param(_)) => Some((Box::new(var.clone()), b.mutable)),
                _ => None,
            });
        let binding = match variable {
            Some((variable, mutable)) => Binding {
                var: Var::Behind(variable, value),
                mutable,
            },
            None => Binding {
                var: Var::Name(value),
                mutable: false,
            },
        };
        self.fr().scopes.last_mut().unwrap().insert(name, binding);
    }

    /// `bind` for a name a pattern takes out of a value.
    fn bind_in_pattern(&mut self, name: &str, mutable: bool) -> usize {
        let l = self.bind(name, mutable);
        self.fr().in_patterns.insert(l);
        l
    }

    fn bind(&mut self, name: &str, mutable: bool) -> usize {
        let l = self.local();
        self.fr().names.push((format!("l{l}"), name.to_string()));
        if !mutable {
            // the binding's own pattern, then its one use
            self.fr().expect.insert(format!("l{l}"), 2);
        }
        self.fr().scopes.last_mut().unwrap().insert(
            name.to_string(),
            Binding {
                var: Var::Local(l),
                mutable,
            },
        );
        l
    }

    fn let_decl(&mut self, d: &ast::LetDecl) -> Result<(), CompileError> {
        let Some(value) = &d.value else {
            // `let x` binds Unit
            let v = unit();
            self.check_let(d, &v);
            match &d.pattern {
                Pattern::Identifier(name) => {
                    let l = self.bind(name, d.mutable);
                    self.emit(format!("OLV_DROP(l{l}); l{l} = OLV_UNIT;"));
                }
                Pattern::Wildcard => {}
                _ => {
                    return self
                        .err("a `let` pattern without a value is not compiled natively yet");
                }
            }
            return Ok(());
        };
        // a lambda bound to a name it reads, with nothing of that name to
        // capture, calls itself by it (the interpreter names it so)
        if let (
            Pattern::Identifier(name),
            Expr::Lambda {
                parameters,
                body,
                return_type,
                ..
            },
        ) = (&d.pattern, see_through(value))
            && !parameters.iter().any(|p| &p.name == name)
            && identifiers(body).contains(name)
            && self.lookup(name).is_none()
            && !matches!(
                self.top_name(name),
                Some(Name::Global(_)) | Some(Name::Func(_)) | Some(Name::Module(_))
            )
        {
            let decl = ast::FunctionDecl {
                name: name.clone(),
                name_span: None,
                type_params: Vec::new(),
                type_param_bounds: Vec::new(),
                parameters: parameters.clone(),
                return_type: return_type.clone(),
                body: (**body).clone(),
            };
            let (ids, caps) = self.nested_group(std::slice::from_ref(&decl))?;
            let v = self.make_closure(
                ids[0],
                &caps,
                Some(name),
                parameters,
                lambda_hands(parameters, body),
            );
            self.check_let(d, &v);
            let o = self.own(v);
            let l = self.bind(name, d.mutable);
            self.emit(format!("OLV_DROP(l{l}); l{l} = {o};"));
            return Ok(());
        }
        let v = self.ex(value)?;
        self.check_let(d, &v);
        match &d.pattern {
            Pattern::Identifier(name) => {
                let o = self.own(v);
                let l = self.bind(name, d.mutable);
                self.emit(format!("OLV_DROP(l{l}); l{l} = {o};"));
            }
            Pattern::Wildcard => self.release(&v),
            p => {
                let names = pattern_names(p);
                let list = self.match_pattern(p, &v)?;
                self.emit(format!(
                    "if ({list} == OLV_UNIT) {{ olr_raise_nomatch(); goto fail; }}"
                ));
                for (i, n) in names.iter().enumerate() {
                    let l = self.bind_in_pattern(n, d.mutable);
                    self.emit(format!("OLV_DROP(l{l}); l{l} = olr_list_get({list}, {i});"));
                }
                self.emit(format!("OLV_DROP({list}); {list} = 0;"));
                self.release(&v);
            }
        }
        Ok(())
    }

    /// A `fn` inside a function: a closure bound to its name. One that
    /// calls itself or a later one is compiled with them as a group
    /// (`block`); this is the rest.
    fn nested_fn(&mut self, f: &ast::FunctionDecl) -> Result<(), CompileError> {
        if mentions(&f.body, &f.name) {
            return self.err(format!(
                "the nested function `{}` calls itself; not compiled natively yet",
                f.name
            ));
        }
        let v = self.lambda(
            &f.parameters,
            &f.body,
            &f.name,
            f.return_type.as_ref(),
            &f.type_params,
        )?;
        let o = self.own(v);
        let l = self.bind(&f.name, false);
        self.emit(format!("OLV_DROP(l{l}); l{l} = {o};"));
        Ok(())
    }

    fn block(&mut self, stmts: &[Statement]) -> Result<V, CompileError> {
        let outer = self.line;
        self.fr().scopes.push(HashMap::new());
        let unopened = !stmts.iter().any(|st| binds_names(unlocate(st, 0).1));
        if unopened {
            let depth = self.fr().scopes.len();
            self.fr().unopened.push(depth);
        }
        let groups = nested_groups(stmts);
        // each group's C functions and captures, made at its first member
        let mut made: HashMap<usize, (Vec<usize>, Vec<String>)> = HashMap::new();
        let mut last = unit();
        let n = stmts.len();
        for (i, st) in stmts.iter().enumerate() {
            if let Statement::FunctionDecl(f) = unlocate(st, 0).1 {
                self.later_bound(
                    f,
                    stmts,
                    groups.iter().find(|g| g.contains(&i)).map_or(i, |g| g[0]),
                )?;
            }
            if let Some(g) = groups.iter().position(|g| g.contains(&i)) {
                if let Statement::Located { line, column, .. } = st {
                    self.at(place(*line, *column));
                }
                let members = &groups[g];
                let decls: Vec<ast::FunctionDecl> = members
                    .iter()
                    .map(|&k| match unlocate(&stmts[k], 0).1 {
                        Statement::FunctionDecl(f) => f.clone(),
                        _ => unreachable!("a group holds functions"),
                    })
                    .collect();
                let (ids, caps) = match made.get(&g) {
                    Some(compiled) => compiled.clone(),
                    None => {
                        let compiled = self.nested_group(&decls)?;
                        made.insert(g, compiled.clone());
                        compiled
                    }
                };
                let pos = members.iter().position(|&k| k == i).unwrap();
                let f = &decls[pos];
                let v = self.make_closure(
                    ids[pos],
                    &caps,
                    Some(&f.name),
                    &f.parameters,
                    lambda_hands(&f.parameters, &f.body),
                );
                let o = self.own(v);
                let l = self.bind(&f.name, false);
                self.emit(format!("OLV_DROP(l{l}); l{l} = {o};"));
                if i + 1 == n {
                    last = unit();
                }
                continue;
            }
            let v = self.stmt(st, i + 1 == n)?;
            if i + 1 == n {
                let is_let = matches!(
                    unlocate(st, 0).1,
                    Statement::LetDecl(_) | Statement::FunctionDecl(_)
                );
                if is_let {
                    last = unit();
                } else {
                    last = v;
                }
            } else {
                self.release(&v);
            }
        }
        // the block's value may be a local of the block: own it first
        let out = if last.owned || last.c.starts_with("OLV_") || last.c.starts_with('k') {
            last
        } else {
            let o = self.own(last);
            let t = self.temp();
            self.emit(format!("{t} = {o};"));
            V { c: t, owned: true }
        };
        if unopened {
            self.fr().unopened.pop();
        }
        self.fr().scopes.pop();
        // what follows in the enclosing statement is placed there; in a
        // function that is one expression there is none, and the run goes on
        // naming the block's last statement
        if self.line != outer && self.fr().expression_at == Some(outer) {
            self.fr().last_nested = Some(self.line);
            self.line = outer;
        } else if self.line != outer {
            self.at(outer);
            self.line = outer;
        }
        Ok(out)
    }

    /// Refuse a nested fn that reads a name the block binds only after
    /// it (`from` on): under `olang run` such a name is found when the
    /// function runs, not when it is made.
    fn later_bound(
        &mut self,
        f: &ast::FunctionDecl,
        stmts: &[Statement],
        from: usize,
    ) -> Result<(), CompileError> {
        let mut later = Vec::new();
        for st in &stmts[from + 1..] {
            if let Statement::LetDecl(d) = unlocate(st, 0).1 {
                later.extend(pattern_names(&d.pattern));
            }
        }
        if later.is_empty() {
            return Ok(());
        }
        for n in identifiers(&f.body) {
            if later.contains(&n)
                && !f.parameters.iter().any(|p| p.name == n)
                && self.lookup(&n).is_none()
            {
                return self.err(format!(
                    "the nested function `{}` reads `{n}`, bound after it; not compiled natively yet",
                    f.name
                ));
            }
        }
        Ok(())
    }

    /// Nested fns that call themselves or each other: each a C function of
    /// one capture array they share, so a call between them is a direct
    /// call with the caller's captures. Their ids and the captures' C
    /// expressions here.
    fn nested_group(
        &mut self,
        decls: &[ast::FunctionDecl],
    ) -> Result<(Vec<usize>, Vec<String>), CompileError> {
        let group = self.module_id(IdKind::Group);
        let ids: Vec<usize> = decls
            .iter()
            .map(|_| self.module_id(IdKind::Lambda))
            .collect();
        let mut caps: Vec<(String, String)> = Vec::new();
        for d in decls {
            for n in identifiers(&d.body) {
                if decls.iter().any(|e| e.name == n) || caps.iter().any(|(c, _)| *c == n) {
                    continue;
                }
                if let Some((c, _)) = self.lookup(&n) {
                    caps.push((n, c));
                }
            }
        }
        for (j, d) in decls.iter().enumerate() {
            let mut fr = Frame::new(self.module(), true, false);
            for (i, (n, outer)) in caps.iter().enumerate() {
                fr.scopes[0].insert(
                    n.clone(),
                    Binding {
                        var: Var::Cap(i),
                        mutable: false,
                    },
                );
                if let Some(&g) = self.fr().copies.get(outer) {
                    fr.copies.insert(format!("cap[{i}]"), g);
                }
            }
            fr.captures = caps.clone();
            for (k, e) in decls.iter().enumerate() {
                let required = e
                    .parameters
                    .iter()
                    .filter(|p| p.default_value.is_none())
                    .count();
                fr.scopes[0].insert(
                    e.name.clone(),
                    Binding {
                        var: Var::Sibling {
                            id: ids[k],
                            arity: e.parameters.len(),
                            required,
                            group,
                            hands: lambda_hands(&e.parameters, &e.body),
                            shape: shape_of(Some(&e.name), &e.parameters),
                        },
                        mutable: false,
                    },
                );
            }
            self.lambda_bounds = d.type_param_bounds.clone();
            let frame = self.lambda_code(
                ids[j],
                fr,
                &d.parameters,
                &d.body,
                &d.name,
                d.return_type.as_ref(),
                &d.type_params,
            )?;
            caps = frame.captures;
        }
        let _ = writeln!(self.statics, "enum {{ NC{group} = {} }};", caps.len());
        Ok((ids, caps.into_iter().map(|(_, c)| c).collect()))
    }

    // ------------------------------------------------------ expressions

    fn ex(&mut self, e: &Expr) -> Result<V, CompileError> {
        Ok(match e {
            Expr::At { expr, .. } => return self.ex(expr),
            Expr::Integer(n) => {
                if *n >= -(1i64 << 62) && *n < (1i64 << 62) {
                    V {
                        c: format!("((olv)(((uint64_t)(INT64_C({n}))) << 1) | 1)"),
                        owned: false,
                    }
                } else {
                    V {
                        c: self.constant(format!("i:{n}"), format!("olr_int(INT64_C({n}))")),
                        owned: false,
                    }
                }
            }
            Expr::Float(x) => V {
                c: self.constant(
                    format!("f:{}", x.to_bits()),
                    format!("olr_float({})", float_c(*x)),
                ),
                owned: false,
            },
            Expr::Boolean(b) => V {
                c: (if *b { "OLV_TRUE" } else { "OLV_FALSE" }).into(),
                owned: false,
            },
            Expr::String(s) | Expr::RawString(s) => V {
                c: self.str_const(s),
                owned: false,
            },
            Expr::Identifier(n) | Expr::LocalRef { name: n, .. } => self.read(n)?,
            Expr::Tuple(items) if items.is_empty() => unit(),
            Expr::Tuple(items) => {
                let vs = self.ex_all(items.iter())?;
                self.collect("olr_tuple", vs)
            }
            Expr::List(items) => {
                if items
                    .iter()
                    .any(|i| matches!(see_through(i), Expr::Spread(_)))
                {
                    return self.via_site(e);
                }
                let vs = self.ex_all(items.iter())?;
                self.collect("olr_list", vs)
            }
            Expr::Assignment { target, value }
            | Expr::LocalAssign {
                name: target,
                value,
                ..
            } => self.assign(target, value)?,
            Expr::Call { callee, arguments } => self.call(callee, arguments, None)?,
            Expr::Pipeline { left, right } => match see_through(right) {
                Expr::Call { callee, arguments } => self.call(callee, arguments, Some(left))?,
                other => self.call(other, &[], Some(left))?,
            },
            Expr::Lambda {
                parameters,
                body,
                return_type,
                ..
            } => self.lambda(parameters, body, "lambda", return_type.as_ref(), &[])?,
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let ends = self.ends_statement(e);
                let r = self.temp();
                let c = self.ex(condition)?;
                let b = self.truth(&c);
                self.release(&c);
                self.emit(format!("if ({b}) {{"));
                self.branch(then_branch, &r, ends)?;
                self.emit("} else {");
                match else_branch {
                    Some(e) => self.branch(e, &r, ends)?,
                    None => {
                        self.fr().indent += 1;
                        self.emit(format!("{r} = OLV_UNIT;"));
                        self.fr().indent -= 1;
                    }
                }
                self.emit("}");
                if !ends {
                    self.after_arms();
                }
                V { c: r, owned: true }
            }
            Expr::Block(stmts) => self.block(stmts)?,
            Expr::BinaryOp { left, op, right } => self.binop(left, op, right)?,
            Expr::UnaryOp { op, operand: x } => {
                let v = self.ex(x)?;
                let site = self.site(
                    &Expr::UnaryOp {
                        op: op.clone(),
                        operand: Box::new(operand(0)),
                    },
                    1,
                );
                let f = match op {
                    UnaryOp::Negate => "ol_neg",
                    UnaryOp::Not => "ol_not",
                };
                let r = self.call_into(format!("{f}({site}, {})", v.c));
                self.release(&v);
                r
            }
            Expr::ForLoop {
                variable,
                iterable,
                body,
            } => self.for_loop(variable, iterable, body)?,
            Expr::WhileLoop { condition, body } => {
                let r = self.loop_value();
                self.emit("for (;;) {");
                self.fr().indent += 1;
                self.emit("if (!olr_poll()) goto fail;");
                self.fr().conds += 1;
                let c = self.ex(condition);
                self.fr().conds -= 1;
                let c = c?;
                let b = self.truth(&c);
                self.release(&c);
                self.emit(format!("if (!({b})) break;"));
                self.fr().loops += 1;
                let v = self.ex(body)?;
                self.fr().loops -= 1;
                self.release(&v);
                self.fr().indent -= 1;
                self.emit("}");
                self.fr().loop_vals.pop();
                r
            }
            Expr::Loop { body } => {
                let r = self.loop_value();
                self.emit("for (;;) {");
                self.fr().indent += 1;
                self.emit("if (!olr_poll()) goto fail;");
                self.fr().loops += 1;
                let v = self.ex(body)?;
                self.fr().loops -= 1;
                self.release(&v);
                self.fr().indent -= 1;
                self.emit("}");
                self.fr().loop_vals.pop();
                r
            }
            Expr::Continue if self.fr().par_body && self.fr().loops == 0 => {
                // the iteration ends; the loop goes on
                self.emit("r = OLV_UNIT; goto done;");
                unit()
            }
            Expr::Break(v) if self.fr().par_body && self.fr().loops == 0 => {
                if let Some(v) = v {
                    let v = self.ex(v)?;
                    self.release(&v);
                }
                self.raise("break cannot cross a par for boundary");
                unit()
            }
            Expr::Return(v) if self.fr().par_body => {
                if let Some(v) = v {
                    let v = self.ex(v)?;
                    self.release(&v);
                }
                self.raise("return cannot cross a par for boundary");
                unit()
            }
            Expr::Break(None) if self.fr().loops > 0 => {
                self.emit("break;");
                unit()
            }
            Expr::Continue if self.fr().loops > 0 => {
                self.emit("continue;");
                unit()
            }
            Expr::Break(Some(v)) if self.fr().loops > 0 => {
                let v = self.ex(v)?;
                let o = self.own(v);
                let r = self.fr().loop_vals.last().cloned().expect("a loop's value");
                self.emit(format!("OLV_DROP({r}); {r} = {o}; break;"));
                unit()
            }
            Expr::Break(Some(_)) => {
                return self.err("`break` outside a loop is not compiled natively yet");
            }
            Expr::Break(None) | Expr::Continue => {
                return self
                    .err("`break` or `continue` outside a loop is not compiled natively yet");
            }
            Expr::Return(v) => {
                if self.fr().top {
                    return self.err("`return` at the top level is not compiled natively yet");
                }
                let o = match v {
                    Some(v) => {
                        let v = self.ex(v)?;
                        self.own(v)
                    }
                    None => "OLV_UNIT".into(),
                };
                self.emit(format!("r = {o}; goto done;"));
                unit()
            }
            Expr::Index { object, index } => {
                let o = self.ex(object)?;
                let i = self.ex(index)?;
                let site = self.site(
                    &Expr::Index {
                        object: Box::new(operand(0)),
                        index: Box::new(operand(1)),
                    },
                    2,
                );
                let r = self.call_into(format!("olr_index({site}, {}, {})", o.c, i.c));
                self.release(&o);
                self.release(&i);
                r
            }
            Expr::FieldAccess { object, field } => self.field(object, field)?,
            Expr::TemplateString { parts } => {
                let mut vals = Vec::new();
                let mut site_parts = Vec::new();
                for p in parts {
                    let v = match p {
                        TemplatePart::Literal(s) => V {
                            c: self.str_const(s),
                            owned: false,
                        },
                        TemplatePart::Interpolation(e) => self.ex(e)?,
                    };
                    site_parts.push(TemplatePart::Interpolation(Box::new(operand(vals.len()))));
                    vals.push(v);
                }
                let site = self.site(&Expr::TemplateString { parts: site_parts }, vals.len());
                let arr = self.array(&vals);
                let t = self.temp();
                self.emit(format!(
                    "{t} = olr_template({site}, {arr}, {});",
                    vals.len()
                ));
                self.close_array(&arr);
                self.check(&t);
                let r = V { c: t, owned: true };
                for v in &vals {
                    self.release(v);
                }
                r
            }
            Expr::ResultOk(x) | Expr::ResultErr(x) => {
                let v = self.ex(x)?;
                let f = if matches!(e, Expr::ResultOk(_)) {
                    "olr_ok"
                } else {
                    "olr_err"
                };
                let r = self.call_into(format!("{f}({})", v.c));
                self.release(&v);
                r
            }
            Expr::Try(x) => {
                if self.fr().top {
                    // `?` at the top level ends the program with the Err,
                    // as the interpreter's error
                    return self.via_site(e);
                }
                let v = self.ex(x)?;
                let t = self.temp();
                let k = self.temp();
                self.emit(format!("{{ int s_ = olr_try({}, &{t});", v.c));
                self.emit(format!(
                    "  if (s_ < 0) goto fail; if (s_ == 0) {{ r = {t}; {t} = 0; goto done; }} }}"
                ));
                let _ = k;
                self.release(&v);
                V { c: t, owned: true }
            }
            Expr::Match { value, arms } => {
                let ends = self.ends_statement(e);
                let v = self.match_expr(value, arms, ends)?;
                if !ends {
                    self.after_arms();
                }
                v
            }
            Expr::AnonymousObject { fields }
                if fields.iter().all(|f| !matches!(f.value, Expr::Spread(_))) =>
            {
                let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                let vs = self.ex_all(fields.iter().map(|f| &f.value))?;
                self.keyed("olr_record", &names, &vs)
            }
            Expr::MapLiteral { entries }
                if entries.iter().all(|m| {
                    matches!(see_through(&m.key), Expr::String(_))
                        && !matches!(m.value, Expr::Spread(_))
                }) =>
            {
                let names: Vec<&str> = entries
                    .iter()
                    .map(|m| match see_through(&m.key) {
                        Expr::String(k) => k.as_str(),
                        _ => unreachable!(),
                    })
                    .collect();
                let vs = self.ex_all(entries.iter().map(|m| &m.value))?;
                self.keyed("olr_map_of", &names, &vs)
            }
            Expr::StructLiteral(literal) => match self.own_struct(literal)? {
                Some(v) => v,
                None => self.via_site(e)?,
            },
            Expr::Range { .. }
            | Expr::MapLiteral { .. }
            | Expr::AnonymousObject { .. }
            | Expr::BitwiseOp { .. }
            | Expr::AssertEq { .. }
            | Expr::AssertNe { .. }
            | Expr::Assert { .. }
            | Expr::AssertTrue { .. }
            | Expr::AssertFalse { .. }
            | Expr::Spawn(_) => self.via_site(e)?,
            Expr::ParForLoop {
                variable,
                iterable,
                body,
            } => self.par_for(variable, iterable, body)?,
            Expr::MacroCall { .. } => return self.err("a macro call is not compiled natively yet"),
            Expr::Spread(_) | Expr::Rest(_) => {
                return self.err("a spread here is not compiled natively yet");
            }
        })
    }

    /// A record (`olr_record`) or a map (`olr_map_of`) of these keys and
    /// values, in order.
    fn keyed(&mut self, make: &str, keys: &[&str], vs: &[V]) -> V {
        let n = keys.len();
        let r = if n == 0 {
            self.call_into(format!("{make}(NULL, NULL, 0)"))
        } else {
            let ks: Vec<String> = keys.iter().map(|k| c_string(k)).collect();
            let words: Vec<&str> = vs.iter().map(|v| v.c.as_str()).collect();
            // the keys and, once made, a map of them to copy: one per literal
            let id = self.module_id(IdKind::Shape);
            let _ = writeln!(
                self.statics,
                "static const char *rk{id}[] = {{ {} }};",
                ks.join(", ")
            );
            let _ = writeln!(self.statics, "OL_VAR void *rt{id};");
            self.call_into(format!(
                "{make}_shaped(&rt{id}, rk{id}, (olv[]){{ {} }}, {n})",
                words.join(", ")
            ))
        };
        for v in vs {
            self.release(v);
        }
        r
    }

    fn ex_all<'e>(
        &mut self,
        items: impl Iterator<Item = &'e Expr>,
    ) -> Result<Vec<V>, CompileError> {
        let mut out = Vec::new();
        for it in items {
            let v = self.ex(it)?;
            // a later item may reassign a variable an earlier one reads
            out.push(v);
        }
        Ok(out)
    }

    /// A C array of the values' words; its name (or NULL).
    fn array(&mut self, vs: &[V]) -> String {
        if vs.is_empty() {
            return "NULL".into();
        }
        let t = self.temp();
        let items: Vec<&str> = vs.iter().map(|v| v.c.as_str()).collect();
        self.emit(format!("{{ olv {t}a[] = {{ {} }};", items.join(", ")));
        // the array lives to the end of the enclosing block opened here
        self.fr().indent += 1;
        format!("{t}a")
    }

    fn close_array(&mut self, arr: &str) {
        if arr != "NULL" {
            self.fr().indent -= 1;
            self.emit("}");
        }
    }

    fn collect(&mut self, f: &str, vs: Vec<V>) -> V {
        let arr = self.array(&vs);
        let t = self.temp();
        self.emit(format!("{t} = {f}({arr}, {});", vs.len()));
        self.close_array(&arr);
        self.check(&t);
        for v in &vs {
            self.release(v);
        }
        V { c: t, owned: true }
    }

    /// An expression the interpreter evaluates, its sub-expressions
    /// compiled and passed in.
    fn via_site(&mut self, e: &Expr) -> Result<V, CompileError> {
        let mut subs: Vec<Expr> = Vec::new();
        let shape = hollow(e, &mut subs);
        let mut vals = Vec::new();
        for s in &subs {
            vals.push(self.ex(s)?);
        }
        let site = self.site(&shape, vals.len());
        let arr = self.array(&vals);
        let t = self.temp();
        self.emit(format!("{t} = olr_eval({site}, {arr}, {});", vals.len()));
        self.close_array(&arr);
        self.check(&t);
        for v in &vals {
            self.release(v);
        }
        Ok(V { c: t, owned: true })
    }

    /// The C condition for a value's truth (an error if not a Bool).
    fn truth(&mut self, v: &V) -> String {
        self.emit(format!(
            "if ({c} != OLV_TRUE && {c} != OLV_FALSE) {{ olr_raise_condition({c}); goto fail; }}",
            c = v.c
        ));
        let f = self.fr();
        f.n_truths += 1;
        let b = format!("b{}", f.n_truths - 1);
        self.emit(format!("int {b} = {} == OLV_TRUE;", v.c));
        b
    }

    fn branch(&mut self, e: &Expr, r: &str, ends: bool) -> Result<(), CompileError> {
        self.fr().indent += 1;
        self.fr().scopes.push(HashMap::new());
        let depth = self.fr().scopes.len();
        self.fr().unopened.push(depth);
        let v = self.arm(e, ends)?;
        let o = self.own(v);
        self.emit(format!("{r} = {o};"));
        self.fr().unopened.pop();
        self.fr().scopes.pop();
        self.fr().indent -= 1;
        Ok(())
    }

    /// `left ?? right`; `or_unit` when it is itself the left of a `??`.
    fn coalesce(&mut self, left: &Expr, right: &Expr, or_unit: bool) -> Result<V, CompileError> {
        let r = self.temp();
        let a = self.or_unit(left)?;
        let o = self.own(a);
        self.emit(format!("{r} = {o};"));
        self.emit(format!("if ({r} == OLV_UNIT) {{"));
        if or_unit && matches!(see_through(right), Expr::Index { .. }) {
            self.fr().indent += 1;
            self.fr().scopes.push(HashMap::new());
            let depth = self.fr().scopes.len();
            self.fr().unopened.push(depth);
            let b = self.or_unit(right)?;
            let o = self.own(b);
            self.emit(format!("{r} = {o};"));
            self.fr().unopened.pop();
            self.fr().scopes.pop();
            self.fr().indent -= 1;
        } else {
            self.branch(right, &r, false)?;
        }
        self.emit("}");
        Ok(V { c: r, owned: true })
    }

    /// An operand a `??` follows: `xs[i]` there is `()` when `i` is
    /// outside the list, as the interpreter answers the same site.
    fn or_unit(&mut self, e: &Expr) -> Result<V, CompileError> {
        match see_through(e) {
            Expr::Index { object, index } => {
                let o = self.ex(object)?;
                let i = self.ex(index)?;
                let site = self.site(
                    &Expr::BinaryOp {
                        left: Box::new(Expr::Index {
                            object: Box::new(operand(0)),
                            index: Box::new(operand(1)),
                        }),
                        op: BinaryOp::Coalesce,
                        right: Box::new(Expr::Tuple(Vec::new().into())),
                    },
                    2,
                );
                let v = self.call_into(format!("olr_index({site}, {}, {})", o.c, i.c));
                self.release(&o);
                self.release(&i);
                Ok(v)
            }
            Expr::BinaryOp {
                left,
                op: BinaryOp::Coalesce,
                right,
            } => self.coalesce(left, right, true),
            _ => self.ex(e),
        }
    }

    fn binop(&mut self, left: &Expr, op: &BinaryOp, right: &Expr) -> Result<V, CompileError> {
        if matches!(op, BinaryOp::Add)
            && let Some(v) = self.handover_add(left, right)?
        {
            return Ok(v);
        }
        match op {
            BinaryOp::And | BinaryOp::Or => {
                let site = self.site(
                    &Expr::BinaryOp {
                        left: Box::new(operand(0)),
                        op: op.clone(),
                        right: Box::new(operand(1)),
                    },
                    2,
                );
                let r = self.temp();
                let a = self.ex(left)?;
                let short = if matches!(op, BinaryOp::And) {
                    "OLV_FALSE"
                } else {
                    "OLV_TRUE"
                };
                self.emit(format!("if ({} == {short}) {r} = {short}; else {{", a.c));
                self.fr().indent += 1;
                self.emit(format!(
                    "if ({c} != OLV_TRUE && {c} != OLV_FALSE) {{ {r} = olr_eval({site}, (olv[]){{ {c}, OLV_UNIT }}, 2); if (!{r}) goto fail; }} else {{",
                    c = a.c
                ));
                self.fr().indent += 1;
                let b = self.ex(right)?;
                self.emit(format!(
                    "if ({c} == OLV_TRUE || {c} == OLV_FALSE) {r} = {c}; else {{ {r} = olr_eval({site}, (olv[]){{ {a}, {c} }}, 2); if (!{r}) goto fail; }}",
                    c = b.c,
                    a = a.c
                ));
                self.release(&b);
                self.fr().indent -= 1;
                self.emit("}");
                self.fr().indent -= 1;
                self.emit("}");
                self.release(&a);
                return Ok(V { c: r, owned: true });
            }
            BinaryOp::Coalesce => {
                return self.coalesce(left, right, false);
            }
            _ => {}
        }
        // an item or field read only to be added or compared is borrowed
        // where it lies: no copy of a Float made and dropped
        let borrowing = matches!(
            op,
            BinaryOp::Add
                | BinaryOp::Subtract
                | BinaryOp::Multiply
                | BinaryOp::Divide
                | BinaryOp::Equal
                | BinaryOp::NotEqual
                | BinaryOp::LessThan
                | BinaryOp::LessThanEqual
                | BinaryOp::GreaterThan
                | BinaryOp::GreaterThanEqual
        );
        let mut holds = Vec::new();
        let a = match (borrowing && simple(right)).then(|| self.borrowed(left)) {
            Some(r) => match r? {
                Some((v, hold)) => {
                    holds.push(hold);
                    v
                }
                None => self.ex(left)?,
            },
            None => self.ex(left)?,
        };
        let b = match borrowing.then(|| self.borrowed(right)) {
            Some(r) => match r? {
                Some((v, hold)) => {
                    holds.push(hold);
                    v
                }
                None => self.ex(right)?,
            },
            None => self.ex(right)?,
        };
        let site = self.site(
            &Expr::BinaryOp {
                left: Box::new(operand(0)),
                op: op.clone(),
                right: Box::new(operand(1)),
            },
            2,
        );
        let f = match op {
            BinaryOp::Add => "ol_add",
            BinaryOp::Subtract => "ol_sub",
            BinaryOp::Multiply => "ol_mul",
            BinaryOp::Divide => "ol_div",
            BinaryOp::Modulo => "ol_mod",
            BinaryOp::Equal => "ol_eq",
            BinaryOp::NotEqual => "ol_ne",
            BinaryOp::LessThan => "ol_lt",
            BinaryOp::LessThanEqual => "ol_le",
            BinaryOp::GreaterThan => "ol_gt",
            BinaryOp::GreaterThanEqual => "ol_ge",
            _ => "ol_other",
        };
        let r = self.call_into(format!("{f}({site}, {}, {})", a.c, b.c));
        self.release(&a);
        self.release(&b);
        for h in holds {
            self.release(&V { c: h, owned: true });
        }
        Ok(r)
    }

    /// `xs[i]` or `r.name` of a local, borrowed for one operation: the
    /// word, and the temp that holds an answer the interpreter made.
    fn borrowed(&mut self, e: &Expr) -> Result<Option<(V, String)>, CompileError> {
        let (object, key) = match see_through(e) {
            Expr::Index { object, index } => (object, Ok(index)),
            Expr::FieldAccess { object, field } => (object, Err(field)),
            _ => return Ok(None),
        };
        let Expr::Identifier(name) = see_through(object) else {
            return Ok(None);
        };
        if self.lookup(name).is_none() {
            return Ok(None);
        }
        let o = self.ex(object)?;
        let hold = self.temp();
        let k = self.fr().n_borrows;
        self.fr().n_borrows += 1;
        match key {
            Ok(index) => {
                let i = self.ex(index)?;
                let site = self.site(
                    &Expr::Index {
                        object: Box::new(operand(0)),
                        index: Box::new(operand(1)),
                    },
                    2,
                );
                self.emit(format!(
                    "bw{k} = olr_index_ref({site}, {}, {}, &{hold}); if (!bw{k}) goto fail;",
                    o.c, i.c
                ));
                self.release(&i);
            }
            Err(field) => {
                let site = self.site(
                    &Expr::FieldAccess {
                        object: Box::new(operand(0)),
                        field: field.to_string(),
                    },
                    1,
                );
                self.emit(format!(
                    "bw{k} = olr_field_ref({site}, {}, {}, &{hold}); if (!bw{k}) goto fail;",
                    o.c,
                    c_string(field)
                ));
            }
        }
        self.release(&o);
        Ok(Some((
            V {
                c: format!("bw{k}"),
                owned: false,
            },
            hold,
        )))
    }

    /// Whether the first variable `value` reads is `name`: the left side of
    /// an operator, or the first argument of a call of a function by its
    /// name or its module's.
    fn starts_with_name(&mut self, value: &Expr, name: &str) -> bool {
        let is_name = |e: &Expr| matches!(see_through(e), Expr::Identifier(n) | Expr::LocalRef { name: n, .. } if n == name);
        match see_through(value) {
            Expr::BinaryOp { left, .. } => is_name(left),
            Expr::Call { callee, arguments } => {
                let by_name = match see_through(callee) {
                    Expr::Identifier(_) => true,
                    Expr::FieldAccess { object, .. } => {
                        matches!(see_through(object), Expr::Identifier(m)
                            if self.lookup(m).is_none() && !matches!(self.top_name(m), Some(Name::Global(_))))
                    }
                    _ => false,
                };
                by_name
                    && matches!(arguments.first(), Some(Argument::Positional(first)) if is_name(first))
            }
            _ => false,
        }
    }

    fn assign(&mut self, target: &str, value: &Expr) -> Result<V, CompileError> {
        if let Some((c, mutable)) = self.lookup(target) {
            if c.starts_with("cap[") {
                return self.err(format!(
                    "assigning `{target}`, which a closure captured, is not compiled natively yet"
                ));
            }
            // a binding without `mut` written: only a `use`d module's code
            // gets here (the entry file is checked before it runs, see
            // `scope_error`), and the run writes it as it would a `mut` one
            let _ = mutable;
            // what changes the value in place needs it there, so a copy that
            // may be empty is filled first where the run reads it first
            let may_be_empty = self.fr().copies.contains_key(&c);
            let read_first = may_be_empty && self.starts_with_name(value, target);
            if read_first {
                let v = self.read(target)?;
                self.emit(format!("if (!{c}) {c} = OLV_DUP({});", v.c));
            }
            if (read_first || !may_be_empty)
                && (self.list_update(&c, target, value)?
                    || self.moving_call(&c, target, value)?
                    || self.moving_add(&c, target, value)?)
            {
                return Ok(unit());
            }
            let v = self.ex(value)?;
            let o = self.own(v);
            self.emit(format!("{{ olv n_ = {o}; OLV_DROP({c}); {c} = n_; }}"));
            return Ok(unit());
        }
        match self.top_name(target) {
            Some(Name::Global(g)) => {
                if self.list_update(&format!("G{g}"), target, value)?
                    || self.moving_call(&format!("G{g}"), target, value)?
                {
                    return Ok(unit());
                }
                let v = self.ex(value)?;
                let o = self.own(v);
                self.emit(format!("{{ olv n_ = {o}; OLV_DROP(G{g}); G{g} = n_; }}"));
                Ok(unit())
            }
            _ => self.err(format!("assigning `{target}` is not compiled natively yet")),
        }
    }

    /// `xs = col.set(xs, i, v)`, `xs = col.swap(xs, i, j)` and `xs[i] = v`
    /// change the list in place when nothing else holds it, as the
    /// interpreter's assignment does; otherwise the builtin makes a copy.
    /// False when `value` is not one of them.
    fn list_update(
        &mut self,
        slot: &str,
        target: &str,
        value: &Expr,
    ) -> Result<bool, CompileError> {
        let Expr::Call { callee, arguments } = value else {
            return Ok(false);
        };
        let mode = match see_through(callee) {
            Expr::FieldAccess { object, field }
                if matches!(see_through(object), Expr::Identifier(m) if m == "col")
                    && (field == "set" || field == "swap") =>
            {
                if self.lookup("col").is_some()
                    || matches!(
                        self.top_name("col"),
                        Some(Name::Global(_)) | Some(Name::Module(_)) | Some(Name::Func(_))
                    )
                {
                    return Ok(false);
                }
                if field == "set" { 0 } else { 1 }
            }
            Expr::Identifier(n) if n == olang::parser::INDEX_SET_BUILTIN => 2,
            _ => return Ok(false),
        };
        let [
            Argument::Positional(list),
            Argument::Positional(first),
            Argument::Positional(second),
        ] = arguments.as_slice()
        else {
            return Ok(false);
        };
        if !matches!(see_through(list), Expr::Identifier(n) if n == target) {
            return Ok(false);
        }
        let a = self.ex(first)?;
        let b = self.ex(second)?;
        let shape = Expr::Call {
            callee: callee.clone(),
            arguments: vec![
                Argument::Positional(operand(0)),
                Argument::Positional(operand(1)),
                Argument::Positional(operand(2)),
            ],
        };
        let site = self.site(&shape, 3);
        let t = self.temp();
        self.emit(format!(
            "if (!olr_list_update(&{slot}, {a}, {b}, {mode})) {{ {t} = olr_eval({site}, (olv[]){{ {slot}, {a}, {b} }}, 3); if (!{t}) goto fail; OLV_DROP({slot}); {slot} = ol_take(&{t}); }}",
            a = a.c,
            b = b.c
        ));
        self.release(&a);
        self.release(&b);
        Ok(true)
    }

    /// `x = f(x, ..)` through the interpreter (a builtin such as
    /// `map_set`, or a function value): `x` is moved into the call, as the
    /// interpreter's assignment does, so the callee may change it in place
    /// when nothing else holds it. False when `value` is not such a call.
    /// `xs = xs + ys`: the list moves out of `xs`, so a list nothing else
    /// holds grows in place.
    fn moving_add(&mut self, slot: &str, target: &str, value: &Expr) -> Result<bool, CompileError> {
        let Expr::BinaryOp {
            left,
            op: BinaryOp::Add,
            right,
        } = see_through(value)
        else {
            return Ok(false);
        };
        if !matches!(see_through(left), Expr::Identifier(n) if n == target)
            || mentions(right, target)
        {
            return Ok(false);
        }
        let b = self.ex(right)?;
        let site = self.site(
            &Expr::BinaryOp {
                left: Box::new(operand(0)),
                op: BinaryOp::Add,
                right: Box::new(operand(1)),
            },
            2,
        );
        let t = self.temp();
        self.emit(format!(
            "{{ olv mv_ = {slot}; {slot} = 0; {t} = olr_add_move({site}, mv_, {}); }}",
            b.c
        ));
        self.check(&t);
        self.emit(format!("{slot} = ol_take(&{t});"));
        self.release(&b);
        Ok(true)
    }

    fn moving_call(
        &mut self,
        slot: &str,
        target: &str,
        value: &Expr,
    ) -> Result<bool, CompileError> {
        let Expr::Call { callee, arguments } = value else {
            return Ok(false);
        };
        let callee = see_through(callee);
        let Some(Argument::Positional(first)) = arguments.first() else {
            return Ok(false);
        };
        if !matches!(see_through(first), Expr::Identifier(n) if n == target)
            || arguments
                .iter()
                .any(|a| matches!(a, Argument::Named { .. }))
        {
            return Ok(false);
        }
        // only what `call` sends through olr_call: not the program's own
        // functions (called directly) nor a method on a value
        match callee {
            Expr::Identifier(n) => {
                if self.lookup(n).is_some() || matches!(self.top_name(n), Some(Name::Func(_))) {
                    return Ok(false);
                }
            }
            Expr::FieldAccess { object, field } => match see_through(object) {
                Expr::Identifier(m) if self.lookup(m).is_none() => match self.top_name(m) {
                    Some(Name::Module(t)) => {
                        if matches!(self.view.export(t, field.to_string()), Some(Name::Func(_))) {
                            return Ok(false);
                        }
                    }
                    Some(Name::Global(_)) | Some(Name::Func(_)) => return Ok(false),
                    _ => {}
                },
                _ => return Ok(false),
            },
            _ => return Ok(false),
        }
        let f = self.ex(callee)?;
        let mut rest = Vec::new();
        for a in &arguments[1..] {
            if let Argument::Positional(e) = a {
                let v = self.ex(e)?;
                // another argument that reads `x` is computed before `x`
                // is handed over; one that is `x` itself (or a borrow out
                // of it) holds its own count
                if mentions(e, target) && !(v.owned && v.c.starts_with('t')) {
                    let t = self.temp();
                    self.emit(format!("{t} = OLV_DUP({});", v.c));
                    rest.push(V { c: t, owned: true });
                } else {
                    rest.push(v);
                }
            }
        }
        let t = self.temp();
        let mut words = vec!["mv_".to_string()];
        words.extend(rest.iter().map(|v| v.c.clone()));
        self.emit(format!(
            "{{ olv mv_ = {slot}; {slot} = 0; {t} = olr_call_move({}, (olv[]){{ {} }}, {}); }}",
            f.c,
            words.join(", "),
            words.len()
        ));
        self.check(&t);
        self.emit(format!("{slot} = ol_take(&{t});"));
        for v in &rest {
            self.release(v);
        }
        self.release(&f);
        Ok(true)
    }

    /// The owned slot of the parameter `e` names, when `e` is one of the
    /// frame's hand-over points.
    fn handover_slot(&mut self, e: &Expr) -> Option<(String, String)> {
        if !self.fr().handover.contains(&(e as *const Expr as usize)) {
            return None;
        }
        let name = match see_through(e) {
            Expr::Identifier(n) | Expr::LocalRef { name: n, .. } => n.clone(),
            _ => return None,
        };
        match self.lookup(&name) {
            Some((slot, false)) if self.fr().expect.contains_key(&slot) => Some((slot, name)),
            _ => None,
        }
    }

    /// An argument computed before `name`'s value is handed over: one
    /// that borrows from it holds its own count.
    fn before_handover(&mut self, e: &Expr, name: &str) -> Result<V, CompileError> {
        let v = self.ex(e)?;
        if mentions(e, name) && !(v.owned && v.c.starts_with('t')) {
            let t = self.temp();
            self.emit(format!("{t} = OLV_DUP({});", v.c));
            return Ok(V { c: t, owned: true });
        }
        Ok(v)
    }

    /// Keep the place of a call of `map`, `filter` or `fold` written at a
    /// file's top level: over a Range, the run places whatever fails in it
    /// there, and lists no frames (`olr_over_range`).
    fn note_top_loop(&mut self, callee: &Expr) {
        if self.fr().top
            && matches!(see_through(callee), Expr::Identifier(n) | Expr::LocalRef { name: n, .. }
                if matches!(n.as_str(), "map" | "filter" | "fold"))
        {
            self.fr().top_loops = true;
            let line = c_place(self.line);
            self.emit(format!("tl_ = {line};"));
        }
    }

    /// `f(acc, ..)` at a hand-over point (`handover_points`): the other
    /// arguments, which may read `acc`, run first, then `acc` is handed
    /// to the call, which may change it in place.
    fn handover_call(
        &mut self,
        callee: &Expr,
        arguments: &[Argument],
    ) -> Result<Option<V>, CompileError> {
        let Some(Argument::Positional(first)) = arguments.first() else {
            return Ok(None);
        };
        if arguments
            .iter()
            .any(|a| matches!(a, Argument::Named { .. }))
        {
            return Ok(None);
        }
        let Some((slot, name)) = self.handover_slot(first) else {
            return Ok(None);
        };
        let f = self.ex(callee)?;
        let mut rest = Vec::new();
        for a in &arguments[1..] {
            if let Argument::Positional(e) = a {
                rest.push(self.before_handover(e, &name)?);
            }
        }
        self.note_top_loop(callee);
        let t = self.temp();
        let mut words = vec!["mv_".to_string()];
        words.extend(rest.iter().map(|v| v.c.clone()));
        self.emit(format!(
            "{{ olv mv_ = {slot}; {slot} = 0; {t} = olr_call_move({}, (olv[]){{ {} }}, {}); }}",
            f.c,
            words.join(", "),
            words.len()
        ));
        self.check_called(&t, &f, callee);
        for v in &rest {
            self.release(v);
        }
        self.release(&f);
        Ok(Some(V { c: t, owned: true }))
    }

    /// `acc + ys` at a hand-over point: a list nothing else holds grows in
    /// place.
    fn handover_add(&mut self, left: &Expr, right: &Expr) -> Result<Option<V>, CompileError> {
        let Some((slot, name)) = self.handover_slot(left) else {
            return Ok(None);
        };
        let b = self.before_handover(right, &name)?;
        let site = self.site(
            &Expr::BinaryOp {
                left: Box::new(operand(0)),
                op: BinaryOp::Add,
                right: Box::new(operand(1)),
            },
            2,
        );
        let t = self.temp();
        self.emit(format!(
            "{{ olv mv_ = {slot}; {slot} = 0; {t} = olr_add_move({site}, mv_, {}); }}",
            b.c
        ));
        self.check(&t);
        self.release(&b);
        Ok(Some(V { c: t, owned: true }))
    }

    /// `f(x, ...)` through the runtime where this is `x`'s last use: the
    /// value handed to the builtin, which then may change it in place.
    fn consuming_call(
        &mut self,
        callee: &Expr,
        arguments: &[Argument],
    ) -> Result<Option<V>, CompileError> {
        let Some(Argument::Positional(first)) = arguments.first() else {
            return Ok(None);
        };
        let name = match see_through(first) {
            Expr::Identifier(n) | Expr::LocalRef { name: n, .. } => n.clone(),
            _ => return Ok(None),
        };
        if self.fr().loops > 0
            || self.fr().conds > 0
            || arguments
                .iter()
                .any(|a| matches!(a, Argument::Named { .. }))
        {
            return Ok(None);
        }
        let Some((slot, mutable)) = self.lookup(&name) else {
            return Ok(None);
        };
        let written = self.fr().counts.get(&name).copied().unwrap_or(0);
        if mutable || self.fr().expect.get(&slot) != Some(&written) {
            return Ok(None);
        }
        let f = self.ex(callee)?;
        let mut rest = Vec::new();
        for a in &arguments[1..] {
            if let Argument::Positional(e) = a {
                rest.push(self.ex(e)?);
            }
        }
        self.note_top_loop(callee);
        let t = self.temp();
        let mut words = vec!["mv_".to_string()];
        words.extend(rest.iter().map(|v| v.c.clone()));
        self.emit(format!(
            "{{ olv mv_ = {slot}; {slot} = 0; {t} = olr_call_move({}, (olv[]){{ {} }}, {}); }}",
            f.c,
            words.join(", "),
            words.len()
        ));
        self.check_called(&t, &f, callee);
        for v in &rest {
            self.release(v);
        }
        self.release(&f);
        Ok(Some(V { c: t, owned: true }))
    }

    fn field(&mut self, object: &Expr, field: &str) -> Result<V, CompileError> {
        // a module's member: a global or a function of the program's,
        // or a stdlib module's (the interpreter's)
        if let Expr::Identifier(m) = see_through(object)
            && self.lookup(m).is_none()
        {
            match self.top_name(m) {
                Some(Name::Module(t)) => return self.member(t, field),
                Some(Name::Global(_)) | Some(Name::Func(_)) => {}
                _ => {
                    let e = Expr::FieldAccess {
                        object: Box::new(ident(m)),
                        field: field.to_string(),
                    };
                    return Ok(V {
                        c: self.interp_value(&e),
                        owned: false,
                    });
                }
            }
        }
        let o = self.ex(object)?;
        let site = self.site(
            &Expr::FieldAccess {
                object: Box::new(operand(0)),
                field: field.to_string(),
            },
            1,
        );
        let r = self.call_into(format!("olr_field({site}, {}, {})", o.c, c_string(field)));
        self.release(&o);
        Ok(r)
    }

    fn member(&mut self, m: ModId, field: &str) -> Result<V, CompileError> {
        match self.view.export(m, field.to_string()) {
            Some(Name::Global(g)) => Ok(V {
                c: format!("ol_g(G{g})"),
                owned: false,
            }),
            Some(Name::Func(f)) => Ok(V {
                c: self.fn_value(f),
                owned: false,
            }),
            Some(Name::Variant(id)) => Ok(self.variant_value(id, field)),
            Some(Name::Interp) => Ok(V {
                c: self.interp_value(&ident(field)),
                owned: false,
            }),
            Some(Name::Olang(module, member)) => Ok(self.olang_member(&module, &member)),
            // not shared: the run's error when it is read, from the
            // module as the run makes it
            _ => {
                let mv = self.module_value(m, 0);
                let site = self.site(
                    &Expr::FieldAccess {
                        object: Box::new(operand(0)),
                        field: field.to_string(),
                    },
                    1,
                );
                let r = self.call_into(format!("olr_eval({site}, (olv[]){{ {} }}, 1)", mv.c));
                self.release(&mv);
                Ok(r)
            }
        }
    }

    // ------------------------------------------------------------ calls

    fn call(
        &mut self,
        callee: &Expr,
        arguments: &[Argument],
        pre: Option<&Expr>,
    ) -> Result<V, CompileError> {
        let callee = see_through(callee);
        // a nested fn of this frame's group, given all its arguments: its
        // C function, with this frame's captures
        if let Expr::Identifier(n) | Expr::LocalRef { name: n, .. } = callee
            && let Some((id, arity, _)) = self.sibling(n)
            && arguments
                .iter()
                .all(|a| matches!(a, Argument::Positional(_)))
            && arguments.len() + pre.is_some() as usize == arity
        {
            let mut vals = Vec::new();
            if let Some(p) = pre {
                vals.push(self.ex(p)?);
            }
            for a in arguments {
                if let Argument::Positional(e) = a {
                    vals.push(self.ex(e)?);
                }
            }
            let arr = self.array(&vals);
            let r = self.call_into(format!("L{id}(cap, {arr}, {arity})"));
            self.close_array(&arr);
            for v in &vals {
                self.release(v);
            }
            return Ok(r);
        }
        // the program's own function, called directly
        let direct = match callee {
            Expr::Identifier(n) | Expr::LocalRef { name: n, .. } if self.lookup(n).is_none() => {
                match self.top_name(n) {
                    Some(Name::Func(f)) => Some(f),
                    _ => None,
                }
            }
            Expr::FieldAccess { object, field } => match see_through(object) {
                Expr::Identifier(m) if self.lookup(m).is_none() => match self.top_name(m) {
                    Some(Name::Module(t)) => match self.view.export(t, field.to_string()) {
                        Some(Name::Func(f)) => Some(f),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        // one whose named arguments do not fit is called as a value is,
        // which raises the run's error
        if let Some(f) = direct
            && named_arguments_fit(&self.view.signature(f).parameters, arguments, pre.is_some())
        {
            return self.direct_call(f, arguments, pre);
        }
        // `describe(v)` for a trait's method: olang's run reaches it by
        // its bare name (its bytecode tier knows each impl's methods as
        // functions); here it is `v.describe()`, dispatched on `v`'s type
        if let Expr::Identifier(n) | Expr::LocalRef { name: n, .. } = callee
            && self.lookup(n).is_none()
            && self.top_name(n).is_none()
            && (pre.is_some() || matches!(arguments.first(), Some(Argument::Positional(_))))
            && self.is_trait_method(n)
        {
            return self.trait_call(n, arguments, pre);
        }
        // `x.f(args)` on a value: the interpreter's method call
        if let Expr::FieldAccess { object, field } = callee {
            let is_value = match see_through(object) {
                Expr::Identifier(m) => {
                    self.lookup(m).is_some()
                        || matches!(
                            self.top_name(m),
                            Some(Name::Global(_)) | Some(Name::Func(_))
                        )
                }
                _ => true,
            };
            if is_value {
                return self.method_call(object, field, arguments, pre);
            }
        }
        if pre.is_none()
            && let Some(v) = self.handover_call(callee, arguments)?
        {
            return Ok(v);
        }
        if pre.is_none()
            && let Some(v) = self.consuming_call(callee, arguments)?
        {
            return Ok(v);
        }
        let f = self.ex(callee)?;
        let mut pos = Vec::new();
        let mut named = Vec::new();
        if let Some(p) = pre {
            pos.push(self.ex(p)?);
        }
        for a in arguments {
            match a {
                Argument::Positional(e) => pos.push(self.ex(e)?),
                Argument::Named { name, value } => named.push((name.clone(), self.ex(value)?)),
            }
        }
        let writer = match see_through(callee) {
            Expr::Identifier(n) | Expr::LocalRef { name: n, .. } => {
                WRITES_FIRST_IN_PLACE.contains(&n.as_str())
                    && self.lookup(n).is_none()
                    && self.top_name(n).is_none()
            }
            _ => false,
        };
        self.note_top_loop(callee);
        let hand_over = writer && pos.first().is_some_and(|v| v.owned && v.c.starts_with('t'));
        let r = if named.is_empty() && hand_over {
            // `map_set(cell.take(c), k, v)`: the first argument is a value
            // nothing else holds, so it is handed over and the builtin
            // writes it in place instead of copying it
            let arr = self.array(&pos);
            let t = self.temp();
            self.emit(format!(
                "{} = 0; {t} = olr_call_move({}, {arr}, {});",
                pos[0].c,
                f.c,
                pos.len()
            ));
            self.close_array(&arr);
            self.check_called(&t, &f, callee);
            V { c: t, owned: true }
        } else if named.is_empty() {
            let arr = self.array(&pos);
            let t = self.temp();
            let known = match see_through(callee) {
                Expr::Identifier(n) | Expr::LocalRef { name: n, .. }
                    if self.lookup(n).is_none() && self.top_name(n).is_none() =>
                {
                    KNOWN_BUILTINS.iter().position(|known| known == n)
                }
                _ => None,
            };
            match known {
                Some(known) => self.emit(format!(
                    "{t} = olr_call_known({known}, {}, {arr}, {});",
                    f.c,
                    pos.len()
                )),
                None => self.emit(format!("{t} = olr_call({}, {arr}, {});", f.c, pos.len())),
            }
            self.close_array(&arr);
            self.check_called(&t, &f, callee);
            V { c: t, owned: true }
        } else {
            let arr = self.array(&pos);
            let nv: Vec<V> = named.iter().map(|(_, v)| v.clone()).collect();
            let narr = self.array(&nv);
            let names: Vec<String> = named.iter().map(|(n, _)| c_string(n)).collect();
            let t = self.temp();
            self.emit(format!(
                "{t} = olr_call_named({}, {arr}, {}, (const char *[]){{ {} }}, {narr}, {});",
                f.c,
                pos.len(),
                names.join(", "),
                named.len()
            ));
            self.close_array(&narr);
            self.close_array(&arr);
            self.check_called(&t, &f, callee);
            V { c: t, owned: true }
        };
        self.release(&f);
        for v in &pos {
            self.release(v);
        }
        for (_, v) in &named {
            self.release(v);
        }
        Ok(r)
    }

    /// `t` is the answer of calling `f`, written `callee`. An error for
    /// calling what is no function names it, as the run's does; the call
    /// itself does not know the name.
    fn check_called(&mut self, t: &str, f: &V, callee: &Expr) {
        let name = match see_through(callee) {
            Expr::Identifier(n) | Expr::LocalRef { name: n, .. } => c_string(n),
            _ => "NULL".to_string(),
        };
        let top = self.frames.last().is_some_and(|frame| frame.top) as i32;
        self.emit(format!(
            "if (!{t}) {{ olr_name_callee({}, {name}, {top}); goto fail; }}",
            f.c
        ));
    }

    fn method_call(
        &mut self,
        object: &Expr,
        field: &str,
        arguments: &[Argument],
        pre: Option<&Expr>,
    ) -> Result<V, CompileError> {
        let mut vals = vec![self.ex(object)?];
        let mut args = Vec::new();
        if let Some(p) = pre {
            args.push(Argument::Positional(operand(vals.len())));
            vals.push(self.ex(p)?);
        }
        for a in arguments {
            match a {
                Argument::Positional(e) => {
                    args.push(Argument::Positional(operand(vals.len())));
                    vals.push(self.ex(e)?);
                }
                Argument::Named { name, value } => {
                    args.push(Argument::Named {
                        name: name.clone(),
                        value: operand(vals.len()),
                    });
                    vals.push(self.ex(value)?);
                }
            }
        }
        let shape = Expr::Call {
            callee: Box::new(Expr::FieldAccess {
                object: Box::new(operand(0)),
                field: field.to_string(),
            }),
            arguments: args,
        };
        let site = self.site(&shape, vals.len());
        let arr = self.array(&vals);
        let t = self.temp();
        self.emit(format!("{t} = olr_eval({site}, {arr}, {});", vals.len()));
        self.close_array(&arr);
        let field = Expr::FieldAccess {
            object: Box::new(operand(0)),
            field: field.to_string(),
        };
        self.check_called(&t, &unit(), &field);
        for v in &vals {
            self.release(v);
        }
        Ok(V { c: t, owned: true })
    }

    fn is_trait_method(&self, name: &str) -> bool {
        self.view.is_trait_method(name.to_string())
    }

    /// A call of a trait's method by its name, made a method call on its
    /// first argument.
    fn trait_call(
        &mut self,
        name: &str,
        arguments: &[Argument],
        pre: Option<&Expr>,
    ) -> Result<V, CompileError> {
        let mut vals = Vec::new();
        let mut args = Vec::new();
        if let Some(p) = pre {
            args.push(Argument::Positional(operand(0)));
            vals.push(self.ex(p)?);
        }
        for a in arguments {
            match a {
                Argument::Positional(e) => {
                    args.push(Argument::Positional(operand(vals.len())));
                    vals.push(self.ex(e)?);
                }
                Argument::Named { name, value } => {
                    args.push(Argument::Named {
                        name: name.clone(),
                        value: operand(vals.len()),
                    });
                    vals.push(self.ex(value)?);
                }
            }
        }
        args.remove(0);
        let shape = Expr::Call {
            callee: Box::new(Expr::FieldAccess {
                object: Box::new(operand(0)),
                field: name.to_string(),
            }),
            arguments: args,
        };
        let site = self.site(&shape, vals.len());
        let arr = self.array(&vals);
        let t = self.temp();
        self.emit(format!("{t} = olr_eval({site}, {arr}, {});", vals.len()));
        self.close_array(&arr);
        self.check(&t);
        for v in &vals {
            self.release(v);
        }
        Ok(V { c: t, owned: true })
    }

    fn direct_call(
        &mut self,
        f: FnId,
        arguments: &[Argument],
        pre: Option<&Expr>,
    ) -> Result<V, CompileError> {
        if pre.is_none()
            && self.fr().self_fn == Some(f)
            && self
                .fr()
                .tail_calls
                .contains(&(arguments.as_ptr() as usize))
        {
            return self.tail_call(f, arguments);
        }
        let view::Signature {
            name: called,
            parameters,
            owned,
            ..
        } = self.view.signature(f);
        let n = parameters.len();
        let mut slots: Vec<Option<V>> = vec![None; n];
        let mut next = 0;
        let mut extra = 0;
        let mut evaluated = Vec::new();
        if let Some(p) = pre {
            let v = self.ex(p)?;
            evaluated.push(v.clone());
            if next < n {
                slots[next] = Some(v);
            } else {
                extra += 1;
            }
            next += 1;
        }
        for a in arguments {
            match a {
                Argument::Positional(e) => {
                    let v = self.ex(e)?;
                    evaluated.push(v.clone());
                    if next < n {
                        slots[next] = Some(v);
                    } else {
                        extra += 1;
                    }
                    next += 1;
                }
                Argument::Named { name, value } => {
                    let Some(j) = parameters
                        .iter()
                        .position(|(parameter, _)| parameter == name)
                    else {
                        return self.err(format!("`{called}` has no parameter `{name}`"));
                    };
                    let v = self.ex(value)?;
                    evaluated.push(v.clone());
                    slots[j] = Some(v);
                }
            }
        }
        let missing = parameters
            .iter()
            .zip(&slots)
            .any(|((_, has_default), s)| s.is_none() && !has_default);
        let r = if extra > 0 || missing {
            let given = next;
            let t = self.temp();
            self.emit(format!("{t} = olr_raise_arity({n}, {given});"));
            self.check(&t);
            V { c: t, owned: true }
        } else {
            let mut handed = Vec::new();
            let args: Vec<String> = slots
                .iter()
                .enumerate()
                .map(|(j, s)| match s {
                    Some(v) if owned[j] && v.owned && v.c.starts_with('t') => {
                        handed.push(v.c.clone());
                        v.c.clone()
                    }
                    Some(v) if owned[j] => format!("OLV_DUP({})", v.c),
                    Some(v) => v.c.clone(),
                    None => "OLV_MISSING".into(),
                })
                .collect();
            // a temporary handed over is the callee's: cleared here as
            // the call takes it, so a failure does not drop it twice
            let call = format!("F{f}({})", args.join(", "));
            if handed.is_empty() {
                self.call_into(call)
            } else {
                let t = self.temp();
                let clears: String = handed.iter().map(|c| format!(" {c} = 0;")).collect();
                self.emit(format!("{{ olv h_ = {call};{clears} {t} = h_; }}"));
                self.check(&t);
                V { c: t, owned: true }
            }
        };
        for v in &evaluated {
            self.release(v);
        }
        Ok(r)
    }

    /// A call to the function being written, in tail position, with all
    /// its arguments: the new arguments replace the old and the function
    /// starts again (`top`), its locals and temps dropped first (`tail`).
    fn tail_call(&mut self, f: FnId, arguments: &[Argument]) -> Result<V, CompileError> {
        let mut vals = Vec::new();
        for a in arguments {
            if let Argument::Positional(e) = a {
                vals.push(self.ex(e)?);
            }
        }
        let mut code = String::from("{");
        let words: Vec<String> = vals.iter().map(|v| self.own(v.clone())).collect();
        for (j, w) in words.iter().enumerate() {
            code.push_str(&format!(" olv n{j}_ = {w};"));
        }
        for (j, owned) in self.view.signature(f).owned.into_iter().enumerate() {
            if owned {
                code.push_str(&format!(" OLV_DROP(a{j}); a{j} = n{j}_;"));
            } else {
                code.push_str(&format!(" OLV_DROP(o{j}); o{j} = n{j}_; a{j} = o{j};"));
            }
        }
        code.push_str(" }");
        self.emit(code);
        for v in &vals {
            self.release(v);
        }
        self.emit("goto tail;");
        self.fr().restarts = true;
        Ok(unit())
    }

    // ---------------------------------------------------------- lambdas

    fn lambda(
        &mut self,
        parameters: &[ast::Parameter],
        body: &Expr,
        name: &str,
        ret: Option<&ast::TypeAnnotation>,
        type_params: &[String],
    ) -> Result<V, CompileError> {
        let id = self.module_id(IdKind::Lambda);
        let fr = Frame::new(self.module(), true, false);
        let frame = self.lambda_code(id, fr, parameters, body, name, ret, type_params)?;
        let caps: Vec<String> = frame.captures.iter().map(|(_, c)| c.clone()).collect();
        Ok(self.make_closure(
            id,
            &caps,
            (name != "lambda").then_some(name),
            parameters,
            frame.hands,
        ))
    }

    /// The closure value of lambda `id` holding these captures (C
    /// expressions of this frame).
    /// `name` is what the value shows as (`<function: name>`); a lambda
    /// has none.
    fn make_closure(
        &mut self,
        id: usize,
        caps: &[String],
        name: Option<&str>,
        parameters: &[ast::Parameter],
        hands: bool,
    ) -> V {
        let shape = c_string(&shape_of(name, parameters));
        let n = parameters.len();
        let required = parameters
            .iter()
            .filter(|p| p.default_value.is_none())
            .count();
        let hands = hands as i32;
        let t = self.temp();
        if caps.is_empty() {
            self.emit(format!(
                "{t} = olr_closure(L{id}, NULL, 0, {n}, {required}, {hands}, {shape});"
            ));
        } else {
            self.emit(format!(
                "{t} = olr_closure(L{id}, (olv[]){{ {} }}, {}, {n}, {required}, {hands}, {shape});",
                caps.join(", "),
                caps.len()
            ));
        }
        self.check(&t);
        V { c: t, owned: true }
    }

    /// Write lambda `id`'s C function `L{id}` in frame `fr`; the frame
    /// after, whose captures the closure needs.
    #[allow(clippy::too_many_arguments)]
    fn lambda_code(
        &mut self,
        id: usize,
        fr: Frame,
        parameters: &[ast::Parameter],
        body: &Expr,
        name: &str,
        ret: Option<&ast::TypeAnnotation>,
        type_params: &[String],
    ) -> Result<Frame, CompileError> {
        self.frames.push(fr);
        let (module, line) = (self.module(), self.shown_line);
        self.fr().line = line;
        self.names
            .push((format!("L{id}"), name.to_string(), module));
        let n = parameters.len();
        let shown = if name == "lambda" { "<lambda>" } else { name };
        let bounds = std::mem::take(&mut self.lambda_bounds);
        let checks = self.annotation_checks(
            shown,
            parameters,
            type_params,
            &bounds,
            ret,
            "args".to_string(),
        );
        self.fr().checks = checks;
        self.fr().counts = name_counts(body);
        // a first parameter handed on (`(acc, x) => map_set(acc, ...)`)
        // is the lambda's own: taken when the caller hands it over (a
        // fold's accumulator), copied when it only lends it, so the call
        // it is handed to may change it in place
        let hands = lambda_hands(parameters, body);
        self.fr().hands = hands;
        if hands {
            let mut points = Vec::new();
            if handover_points(&parameters[0].name, body, &mut points) {
                self.fr().handover.extend(points);
            }
        }
        for j in 0..n {
            if j == 0 && hands {
                continue;
            }
            self.emit(format!("olv a{j} = args[{j}];"));
        }
        // as a function's: a parameter with a default is a local, the
        // default run here when the argument is missing
        for (j, p) in parameters.iter().enumerate() {
            match &p.default_value {
                None if j == 0 && hands => {
                    let l = self.local();
                    self.fr().pre =
                        format!("    l{l} = (n & OL_HAND0) ? args[0] : OLV_DUP(args[0]);\n");
                    self.fr().expect.insert(format!("l{l}"), 1);
                    self.fr().scopes[0].insert(
                        p.name.clone(),
                        Binding {
                            var: Var::Local(l),
                            mutable: false,
                        },
                    );
                }
                None => {
                    self.fr().scopes[0].insert(
                        p.name.clone(),
                        Binding {
                            var: Var::Param(j),
                            mutable: false,
                        },
                    );
                }
                Some(d) => {
                    let l = self.local();
                    self.emit(format!("if (a{j} == OLV_MISSING) {{"));
                    self.fr().indent += 1;
                    let v = self.ex(d)?;
                    let o = self.own(v);
                    self.emit(format!("l{l} = {o};"));
                    self.fr().indent -= 1;
                    self.emit(format!("}} else l{l} = OLV_DUP(a{j});"));
                    self.fr().scopes[0].insert(
                        p.name.clone(),
                        Binding {
                            var: Var::Local(l),
                            mutable: false,
                        },
                    );
                }
            }
        }
        self.copy_assigned(body)?;
        let saved_line = self.line;
        self.enter_body(body);
        let v = self.ex(body)?;
        let o = self.own(v);
        self.emit(format!("r = {o};"));
        let frame = self.frames.pop().unwrap();
        self.line = saved_line;
        self.shown_line = line;
        let sig = format!("OL_FN olv L{id}(const olv *cap, const olv *args, size_t n)");
        let _ = writeln!(self.protos, "{sig};");
        self.finish(&sig, &frame, name);
        Ok(frame)
    }

    /// A name the body assigns that lives outside this function (captured
    /// by a closure, or a module's global) gets a copy of its own here:
    /// the interpreter's function writes to its copy of the enclosing
    /// scope, so the write is seen inside the call and nowhere else.
    fn copy_assigned(&mut self, body: &Expr) -> Result<(), CompileError> {
        if self.fr().top {
            return Ok(());
        }
        for name in assigned_names(body) {
            let (c, copy_of) = match self.lookup(&name) {
                Some((c, _)) if c.starts_with("cap[") => {
                    let copy_of = self.fr().copies.get(&c).copied();
                    (c, copy_of)
                }
                // a parameter written in the body (a module's code may:
                // only the entry file is held to `mut` before it runs)
                Some((c, _)) if c.starts_with('a') => (c, None),
                Some(_) => continue,
                None => match self.top_name(&name) {
                    // unbound, it is an error only where it is read: here
                    // the name may also be a local's of the body
                    Some(Name::Global(g)) if self.is_read_early(g, &name) => {
                        (format!("G{g}"), Some(g))
                    }
                    Some(Name::Global(g)) => (format!("ol_g(G{g})"), None),
                    _ => continue,
                },
            };
            let l = self.local();
            self.emit(format!("l{l} = OLV_DUP({c});"));
            if let Some(g) = copy_of {
                self.fr().copies.insert(format!("l{l}"), g);
            }
            self.fr().scopes[0].insert(
                name,
                Binding {
                    var: Var::Local(l),
                    mutable: true,
                },
            );
        }
        Ok(())
    }

    // ------------------------------------------------------------ loops

    /// `par for x in xs { body }`: the body compiled as a function of `x`,
    /// the loop the interpreter's, so its threads, its kinds of iterable
    /// and the error it reports when several iterations fail are olang's.
    fn par_for(&mut self, variable: &str, iterable: &Expr, body: &Expr) -> Result<V, CompileError> {
        let items = self.ex(iterable)?;
        let id = self.module_id(IdKind::Lambda);
        let mut fr = Frame::new(self.module(), true, false);
        fr.par_body = true;
        let params = vec![ast::Parameter {
            name: variable.to_string(),
            type_annotation: None,
            default_value: None,
        }];
        let frame = self.lambda_code(id, fr, &params, body, "par for", None, &[])?;
        let caps: Vec<String> = frame.captures.iter().map(|(_, c)| c.clone()).collect();
        let f = self.make_closure(id, &caps, None, &params, frame.hands);
        let shape = Expr::ParForLoop {
            variable: "__x".to_string(),
            iterable: Box::new(operand(0)),
            body: Box::new(Expr::Call {
                callee: Box::new(operand(1)),
                arguments: vec![Argument::Positional(ident("__x"))],
            }),
        };
        let site = self.site(&shape, 2);
        let vals = [items, f];
        let arr = self.array(&vals);
        let t = self.temp();
        self.emit(format!("{t} = olr_eval({site}, {arr}, 2);"));
        self.close_array(&arr);
        self.check(&t);
        for v in &vals {
            self.release(v);
        }
        Ok(V { c: t, owned: true })
    }

    /// Raise a runtime error with this message here.
    fn raise(&mut self, msg: &str) {
        self.emit(format!("olr_raise({}); goto fail;", c_string(msg)));
    }

    fn for_loop(
        &mut self,
        variable: &str,
        iterable: &Expr,
        body: &Expr,
    ) -> Result<V, CompileError> {
        let r = self.loop_value();
        self.for_loop_in(variable, iterable, body)?;
        self.fr().loop_vals.pop();
        Ok(r)
    }

    /// A loop's value: Unit until a `break` gives one. Popped from
    /// `loop_vals` by the caller when the loop is written.
    fn loop_value(&mut self) -> V {
        let r = self.temp();
        self.emit(format!("{r} = OLV_UNIT;"));
        self.fr().loop_vals.push(r.clone());
        V { c: r, owned: true }
    }

    fn for_loop_in(
        &mut self,
        variable: &str,
        iterable: &Expr,
        body: &Expr,
    ) -> Result<V, CompileError> {
        // `for i in a..b`: a C loop while both ends are Ints
        if let Expr::Range {
            start,
            end,
            inclusive,
        } = see_through(iterable)
        {
            let a = self.ex(start)?;
            let b = self.ex(end)?;
            let site = self.site(
                &Expr::Range {
                    start: Box::new(operand(0)),
                    end: Box::new(operand(1)),
                    inclusive: *inclusive,
                },
                2,
            );
            let k = self.fr().n_iters;
            self.fr().n_iters += 1;
            self.emit(format!("olr_iter_free(i{k}); i{k} = 0;"));
            self.emit(format!(
                "i{k} = olr_range_iter({site}, {}, {}, {}); if (!i{k}) goto fail;",
                a.c, b.c, *inclusive as i32
            ));
            self.release(&a);
            self.release(&b);
            return self.iter_body(k, variable, body);
        }
        let v = self.ex(iterable)?;
        let k = self.fr().n_iters;
        self.fr().n_iters += 1;
        self.emit(format!("olr_iter_free(i{k}); i{k} = olr_iter({});", v.c));
        self.release(&v);
        self.emit(format!("if (!i{k}) goto fail;"));
        self.iter_body(k, variable, body)
    }

    fn iter_body(&mut self, k: usize, variable: &str, body: &Expr) -> Result<V, CompileError> {
        self.emit("for (;;) {");
        self.fr().indent += 1;
        self.fr().scopes.push(HashMap::new());
        let l = self.bind(variable, false);
        self.emit(format!(
            "{{ olv x_ = olr_next(i{k}); if (!x_) break; OLV_DROP(l{l}); l{l} = x_; }}"
        ));
        self.emit("if (!olr_poll()) goto fail;");
        self.fr().loops += 1;
        let v = self.ex(body)?;
        self.fr().loops -= 1;
        self.release(&v);
        self.fr().scopes.pop();
        self.fr().indent -= 1;
        self.emit("}");
        self.emit(format!("olr_iter_free(i{k}); i{k} = 0;"));
        Ok(unit())
    }

    // ---------------------------------------------------------- patterns

    /// Test `p` against `v`: a temp holding the bound values as a List,
    /// or `()` when it does not match.
    fn match_pattern(&mut self, p: &Pattern, v: &V) -> Result<String, CompileError> {
        let p = &self.own_variants(p);
        let names = pattern_names(p);
        if let Pattern::Guarded { .. } = p {
            return self.err("a guard inside a pattern is not compiled natively yet");
        }
        if natively_matched(p) {
            // tested here; the names' values gathered into the list
            let t = self.temp();
            let id = self.module_id(IdKind::Lambda);
            let no = format!("mp{id}_no");
            let end = format!("mp{id}_end");
            self.emit("{");
            self.fr().indent += 1;
            self.fr().scopes.push(HashMap::new());
            let mut held = Vec::new();
            self.test_pattern(p, &v.c, &no, &mut held);
            let words: Vec<String> = names
                .iter()
                .map(|n| {
                    self.lookup(n)
                        .map(|(c, _)| c)
                        .expect("bound by the pattern")
                })
                .collect();
            if words.is_empty() {
                self.emit(format!("{t} = olr_list(NULL, 0);"));
            } else {
                self.emit(format!(
                    "{{ olv xs_[] = {{ {} }}; {t} = olr_list(xs_, {}); }}",
                    words.join(", "),
                    words.len()
                ));
            }
            for h in &held {
                self.emit(format!("OLV_DROP({h}); {h} = 0;"));
            }
            self.emit(format!("goto {end};"));
            self.emit(format!("{no}: ;"));
            for h in &held {
                self.emit(format!("OLV_DROP({h}); {h} = 0;"));
            }
            self.emit(format!("{t} = OLV_UNIT;"));
            self.emit(format!("{end}: ;"));
            self.fr().scopes.pop();
            self.fr().indent -= 1;
            self.emit("}");
            self.check(&t);
            return Ok(t);
        }
        let shape = Expr::Match {
            value: Box::new(operand(0)),
            arms: vec![
                MatchArm {
                    pattern: p.clone(),
                    guard: None,
                    expression: Expr::List(
                        names.iter().map(|n| ident(n)).collect::<Vec<_>>().into(),
                    ),
                },
                MatchArm {
                    pattern: Pattern::Wildcard,
                    guard: None,
                    expression: Expr::Tuple(Arc::new(Vec::new())),
                },
            ],
        };
        let site = self.site(&shape, 1);
        let t = self.temp();
        self.emit(format!("{t} = olr_eval({site}, (olv[]){{ {} }}, 1);", v.c));
        self.check(&t);
        Ok(t)
    }

    /// The pattern with each plain variant that another enum has a variant
    /// of the same name as written as a variant: the interpreter would take
    /// the name for whichever was declared last.
    fn own_variants(&self, p: &Pattern) -> Pattern {
        let all = |ps: &[Pattern]| ps.iter().map(|p| self.own_variants(p)).collect::<Vec<_>>();
        let boxed = |p: &Pattern| Box::new(self.own_variants(p));
        let fields = |fs: &[(String, Pattern)]| {
            fs.iter()
                .map(|(name, p)| (name.clone(), self.own_variants(p)))
                .collect::<Vec<_>>()
        };
        match p {
            Pattern::Identifier(n) => match self.top_name(n) {
                Some(Name::Variant(id))
                    if self.view.variant(id).plain && self.view.variant_global(id).is_some() =>
                {
                    Pattern::EnumVariant {
                        variant_name: self.view.variant(id).name,
                        patterns: Vec::new(),
                    }
                }
                _ => p.clone(),
            },
            Pattern::List { patterns, rest } => Pattern::List {
                patterns: all(patterns),
                rest: rest.clone(),
            },
            Pattern::Tuple(ps) => Pattern::Tuple(all(ps)),
            Pattern::Ok(q) => Pattern::Ok(boxed(q)),
            Pattern::Err(q) => Pattern::Err(boxed(q)),
            Pattern::EnumVariant {
                variant_name,
                patterns,
            } => Pattern::EnumVariant {
                variant_name: variant_name.clone(),
                patterns: all(patterns),
            },
            Pattern::Struct {
                type_name,
                field_patterns,
            } => Pattern::Struct {
                type_name: type_name.clone(),
                field_patterns: fields(field_patterns),
            },
            Pattern::AnonymousStruct { field_patterns } => Pattern::AnonymousStruct {
                field_patterns: fields(field_patterns),
            },
            Pattern::Or { alternatives } => Pattern::Or {
                alternatives: all(alternatives),
            },
            Pattern::Guarded { pattern, guard } => Pattern::Guarded {
                pattern: boxed(pattern),
                guard: guard.clone(),
            },
            Pattern::Literal(_) | Pattern::Wildcard | Pattern::Range { .. } | Pattern::Rest(_) => {
                p.clone()
            }
        }
    }

    fn match_expr(
        &mut self,
        value: &Expr,
        arms: &[MatchArm],
        ends: bool,
    ) -> Result<V, CompileError> {
        let v = self.ex(value)?;
        let r = self.temp();
        let id = self.module_id(IdKind::Lambda); // a unique label
        let end = format!("m{id}_end");
        for (arm_no, arm) in arms.iter().enumerate() {
            let own = self.own_variants(&arm.pattern);
            let mut pattern = &own;
            let mut guard = arm.guard.as_deref();
            if let Pattern::Guarded {
                pattern: p,
                guard: g,
            } = pattern
            {
                pattern = p;
                guard = Some(g);
            }
            self.emit("{");
            self.fr().indent += 1;
            self.fr().scopes.push(HashMap::new());
            match pattern {
                Pattern::Wildcard => {}
                Pattern::Identifier(n) if !is_variant_like(n) => {
                    let l = self.bind_in_pattern(n, false);
                    self.emit(format!("OLV_DROP(l{l}); l{l} = OLV_DUP({});", v.c));
                }
                Pattern::Literal(lit) if is_simple_literal(lit) => {
                    let k = self.literal(lit);
                    self.emit(format!("if (ol_same({}, {k})) {{", v.c));
                    self.fr().indent += 1;
                }
                p if guard.is_none() && natively_matched(p) => {
                    let no = format!("m{id}_no{arm_no}");
                    let mut held = Vec::new();
                    self.test_pattern(p, &v.c, &no, &mut held);
                    for t in &held {
                        self.emit(format!("OLV_DROP({t}); {t} = 0;"));
                    }
                    let body = self.arm(&arm.expression, ends)?;
                    let o = self.own(body);
                    self.emit(format!("{r} = {o}; goto {end};"));
                    self.emit(format!("{no}: ;"));
                    for t in &held {
                        self.emit(format!("OLV_DROP({t}); {t} = 0;"));
                    }
                    self.fr().scopes.pop();
                    self.fr().indent -= 1;
                    self.emit("}");
                    continue;
                }
                p => {
                    let names = pattern_names(p);
                    let list = self.match_pattern(p, &v)?;
                    self.emit(format!("if ({list} != OLV_UNIT) {{"));
                    self.fr().indent += 1;
                    for (i, n) in names.iter().enumerate() {
                        let l = self.bind_in_pattern(n, false);
                        self.emit(format!("OLV_DROP(l{l}); l{l} = olr_list_get({list}, {i});"));
                    }
                    self.emit(format!("OLV_DROP({list}); {list} = 0;"));
                }
            }
            let opened = !matches!(pattern, Pattern::Wildcard)
                && !matches!(pattern, Pattern::Identifier(n) if !is_variant_like(n));
            if let Some(g) = guard {
                let gv = self.ex(g)?;
                let b = self.truth(&gv);
                self.release(&gv);
                self.emit(format!("if ({b}) {{"));
                self.fr().indent += 1;
            }
            let body = self.arm(&arm.expression, ends)?;
            let o = self.own(body);
            self.emit(format!("{r} = {o}; goto {end};"));
            if guard.is_some() {
                self.fr().indent -= 1;
                self.emit("}");
            }
            if opened {
                self.fr().indent -= 1;
                self.emit("}");
            }
            self.fr().scopes.pop();
            self.fr().indent -= 1;
            self.emit("}");
        }
        self.emit("olr_raise_nomatch(); goto fail;");
        self.emit(format!("{end}: ;"));
        self.release(&v);
        Ok(V { c: r, owned: true })
    }

    /// Test `p` against the word `v` (borrowed), jumping to `no` when it
    /// does not match and binding its names when it does. Words taken
    /// apart are owned temps, listed in `held` for the caller to drop.
    fn test_pattern(&mut self, p: &Pattern, v: &str, no: &str, held: &mut Vec<String>) {
        match p {
            Pattern::Wildcard => {}
            Pattern::Identifier(n) => {
                let l = self.bind_in_pattern(n, false);
                self.emit(format!("OLV_DROP(l{l}); l{l} = OLV_DUP({v});"));
            }
            Pattern::Literal(lit) => {
                let k = self.literal(lit);
                self.emit(format!("if (!ol_same({v}, {k})) goto {no};"));
            }
            Pattern::Ok(q) | Pattern::Err(q) => {
                let which = matches!(p, Pattern::Err(_)) as i32;
                let t = self.temp();
                held.push(t.clone());
                self.emit(format!("if (!olr_pat_ok({v}, {which}, &{t})) goto {no};"));
                self.test_pattern(q, &t.clone(), no, held);
            }
            Pattern::Tuple(qs)
            | Pattern::List { patterns: qs, .. }
            | Pattern::EnumVariant { patterns: qs, .. } => {
                let parts: Vec<String> = qs.iter().map(|_| self.temp()).collect();
                held.extend(parts.iter().cloned());
                let n = qs.len();
                let out = if n == 0 {
                    "NULL".to_string()
                } else {
                    // the parts land in consecutive temps through a small array
                    "pa_".to_string()
                };
                let call = match p {
                    Pattern::Tuple(_) => format!("olr_pat_seq({v}, 0, {n}, {out})"),
                    Pattern::List { .. } => format!("olr_pat_seq({v}, 1, {n}, {out})"),
                    Pattern::EnumVariant { variant_name, .. } => {
                        format!(
                            "olr_pat_variant({v}, {}, {n}, {out})",
                            c_string(variant_name)
                        )
                    }
                    _ => unreachable!(),
                };
                if n == 0 {
                    self.emit(format!("if (!{call}) goto {no};"));
                } else {
                    let copy: Vec<String> = parts
                        .iter()
                        .enumerate()
                        .map(|(i, t)| format!("{t} = pa_[{i}];"))
                        .collect();
                    self.emit(format!(
                        "{{ olv pa_[{n}]; if (!{call}) goto {no}; {} }}",
                        copy.join(" ")
                    ));
                }
                for (q, t) in qs.iter().zip(parts.iter()) {
                    self.test_pattern(q, t, no, held);
                }
            }
            _ => unreachable!("natively_matched said yes"),
        }
    }

    fn literal(&mut self, v: &ast::Value) -> String {
        match v {
            ast::Value::Integer(n) if *n >= -(1i64 << 62) && *n < (1i64 << 62) => {
                format!("((olv)(((uint64_t)(INT64_C({n}))) << 1) | 1)")
            }
            ast::Value::Boolean(b) => (if *b { "OLV_TRUE" } else { "OLV_FALSE" }).into(),
            ast::Value::Unit => "OLV_UNIT".into(),
            ast::Value::String(s) => self.str_const(s),
            other => {
                let json = serde_json::to_string(other).unwrap();
                self.constant(
                    format!("v:{json}"),
                    format!("olr_value_json({})", c_string(&json)),
                )
            }
        }
    }
}

/// Patterns whose test is compiled: the rest go to the interpreter.
/// The calls to `name` (with `n` positional arguments) in tail position
/// of `e`, a function's body: `if` branches, a block's last statement,
/// `match` arms and `return`'s value, as `olang run` finds them
/// (`eval_tail_expr`). Each by the address of its argument list.
fn tail_self_calls(e: &Expr, name: &str, n: usize, out: &mut HashSet<usize>) {
    match e {
        Expr::At { expr, .. } => tail_self_calls(expr, name, n, out),
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => {
            tail_self_calls(then_branch, name, n, out);
            if let Some(e) = else_branch {
                tail_self_calls(e, name, n, out);
            }
        }
        Expr::Block(stmts) => {
            let mut last = stmts.last();
            while let Some(Statement::Located { stmt, .. }) = last {
                last = Some(stmt);
            }
            if let Some(Statement::Expression(e)) = last {
                tail_self_calls(e, name, n, out);
            }
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                tail_self_calls(&arm.expression, name, n, out);
            }
        }
        Expr::Return(Some(e)) => tail_self_calls(e, name, n, out),
        Expr::Call { callee, arguments } => {
            if let Expr::Identifier(c) | Expr::LocalRef { name: c, .. } = see_through(callee)
                && c == name
                && arguments.len() == n
                && arguments
                    .iter()
                    .all(|a| matches!(a, Argument::Positional(_)))
            {
                out.insert(arguments.as_ptr() as usize);
            }
        }
        _ => {}
    }
}

/// The first scoping or mutability error in a program's statements
/// (`olang::scoping`, which `olang run` applies to the entry file before
/// anything runs).
pub fn scope_error(statements: &[Statement]) -> Option<olang::scoping::ScopeError> {
    let program = olang::ast::Program {
        statements: statements.to_vec(),
    };
    olang::scoping::validate_program(&program, &mut olang::scoping::Predefined::new())
        .into_iter()
        .next()
}

fn natively_matched(p: &Pattern) -> bool {
    match p {
        Pattern::Wildcard => true,
        Pattern::Identifier(n) => !is_variant_like(n),
        Pattern::Literal(l) => is_simple_literal(l),
        Pattern::Ok(q) | Pattern::Err(q) => natively_matched(q),
        Pattern::Tuple(qs) | Pattern::EnumVariant { patterns: qs, .. } => {
            qs.iter().all(natively_matched)
        }
        Pattern::List {
            patterns,
            rest: None,
        } => patterns.iter().all(natively_matched),
        _ => false,
    }
}

fn is_simple_literal(v: &ast::Value) -> bool {
    matches!(
        v,
        ast::Value::Integer(_) | ast::Value::Boolean(_) | ast::Value::Unit | ast::Value::String(_)
    )
}

fn unit() -> V {
    V {
        c: "OLV_UNIT".into(),
        owned: false,
    }
}

fn sanitize(s: &str) -> String {
    s.replace("*/", "* /")
}

fn float_c(x: f64) -> String {
    if x.is_nan() {
        "NAN".into()
    } else if x.is_infinite() {
        if x > 0.0 {
            "INFINITY".into()
        } else {
            "-INFINITY".into()
        }
    } else {
        format!("{:?}", x)
    }
}

/// Whether `e` mentions the name anywhere (a cheap over-approximation
/// through the serialized tree).
/// The nested fns of a block that call themselves or one declared after
/// them, grouped (by statement index, in order) with the ones they call,
/// so each group compiles to functions that call each other directly.
fn nested_groups(stmts: &[Statement]) -> Vec<Vec<usize>> {
    let fns: Vec<(usize, &ast::FunctionDecl)> = stmts
        .iter()
        .enumerate()
        .filter_map(|(i, st)| match unlocate(st, 0).1 {
            Statement::FunctionDecl(f) => Some((i, f)),
            _ => None,
        })
        .collect();
    let names: HashSet<&str> = fns.iter().map(|(_, f)| f.name.as_str()).collect();
    if fns.is_empty() || names.len() != fns.len() {
        // a name declared twice: which one a call finds depends on when
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..fns.len()).collect();
    fn root(p: &mut [usize], mut a: usize) -> usize {
        while p[a] != a {
            p[a] = p[p[a]];
            a = p[a];
        }
        a
    }
    let mut grouped = vec![false; fns.len()];
    for a in 0..fns.len() {
        for b in a..fns.len() {
            if mentions(&fns[a].1.body, &fns[b].1.name) {
                grouped[a] = true;
                grouped[b] = true;
                let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
                parent[ra] = rb;
            }
        }
    }
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut by_root: HashMap<usize, usize> = HashMap::new();
    for a in 0..fns.len() {
        if !grouped[a] {
            continue;
        }
        let r = root(&mut parent, a);
        let g = *by_root.entry(r).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        out[g].push(fns[a].0);
    }
    out
}

/// The names `e` assigns (`x = ...`), in order, each once.
fn assigned_names(e: &Expr) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(o) => {
                let target = o
                    .get("Assignment")
                    .and_then(|a| a.get("target"))
                    .or_else(|| o.get("LocalAssign").and_then(|a| a.get("name")));
                if let Some(serde_json::Value::String(n)) = target
                    && !out.contains(n)
                {
                    out.push(n.clone());
                }
                o.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::to_value(e) {
        walk(&v, &mut out);
    }
    out
}

/// Every name `e` reads as an identifier, in order, each once.
fn identifiers(e: &Expr) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(o) => {
                let name = o
                    .get("Identifier")
                    .or_else(|| o.get("LocalRef").and_then(|a| a.get("name")));
                if let Some(serde_json::Value::String(n)) = name
                    && !out.contains(n)
                {
                    out.push(n.clone());
                }
                o.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::to_value(e) {
        walk(&v, &mut out);
    }
    out
}

/// `e` with each direct sub-expression replaced by an operand `__eN`
/// (pushed to `subs`), for an expression the interpreter evaluates whose
/// parts are compiled.
fn hollow(e: &Expr, subs: &mut Vec<Expr>) -> Expr {
    let take = |x: &Expr, subs: &mut Vec<Expr>| -> Box<Expr> {
        // literals stay in place
        match see_through(x) {
            Expr::Integer(_)
            | Expr::Float(_)
            | Expr::Boolean(_)
            | Expr::String(_)
            | Expr::RawString(_) => Box::new(see_through(x).clone()),
            other => {
                subs.push(other.clone());
                Box::new(operand(subs.len() - 1))
            }
        }
    };
    match e {
        Expr::At { expr, .. } => hollow(expr, subs),
        Expr::Range {
            start,
            end,
            inclusive,
        } => Expr::Range {
            start: take(start, subs),
            end: take(end, subs),
            inclusive: *inclusive,
        },
        Expr::MapLiteral { entries } => Expr::MapLiteral {
            entries: entries
                .iter()
                .map(|en| MapEntry {
                    key: *take(&en.key, subs),
                    value: *take(&en.value, subs),
                })
                .collect(),
        },
        Expr::AnonymousObject { fields } => Expr::AnonymousObject {
            fields: fields
                .iter()
                .map(|f| FieldValue {
                    name: f.name.clone(),
                    value: *take(&f.value, subs),
                })
                .collect(),
        },
        Expr::StructLiteral(s) => Expr::StructLiteral(ast::StructLiteral {
            type_name: s.type_name.clone(),
            fields: s
                .fields
                .iter()
                .map(|f| FieldValue {
                    name: f.name.clone(),
                    value: *take(&f.value, subs),
                })
                .collect(),
        }),
        Expr::BitwiseOp { left, op, right } => Expr::BitwiseOp {
            left: take(left, subs),
            op: op.clone(),
            right: take(right, subs),
        },
        Expr::AssertEq {
            actual,
            expected,
            message,
        } => Expr::AssertEq {
            actual: take(actual, subs),
            expected: take(expected, subs),
            message: message.clone(),
        },
        Expr::AssertNe {
            actual,
            expected,
            message,
        } => Expr::AssertNe {
            actual: take(actual, subs),
            expected: take(expected, subs),
            message: message.clone(),
        },
        Expr::Assert { condition, message } => Expr::Assert {
            condition: take(condition, subs),
            message: message.clone(),
        },
        Expr::AssertTrue {
            expression,
            message,
        } => Expr::AssertTrue {
            expression: take(expression, subs),
            message: message.clone(),
        },
        Expr::AssertFalse {
            expression,
            message,
        } => Expr::AssertFalse {
            expression: take(expression, subs),
            message: message.clone(),
        },
        Expr::Spawn(x) => match see_through(x) {
            Expr::Call { callee, arguments } => Expr::Spawn(Box::new(Expr::Call {
                callee: take(callee, subs),
                arguments: arguments
                    .iter()
                    .map(|a| match a {
                        Argument::Positional(e) => Argument::Positional(*take(e, subs)),
                        Argument::Named { name, value } => Argument::Named {
                            name: name.clone(),
                            value: *take(value, subs),
                        },
                    })
                    .collect(),
            })),
            // `spawn { ... }`: the block runs in the task, as a compiled
            // function of nothing the task calls (evaluating it here
            // would run it on this thread)
            other => Expr::Spawn(Box::new(Expr::Call {
                callee: take(
                    &Expr::Lambda {
                        parameters: Vec::new(),
                        body: Box::new(other.clone()),
                        return_type: None,
                        line: olang::ast::SrcLine::default(),
                    },
                    subs,
                ),
                arguments: Vec::new(),
            })),
        },
        Expr::List(items) => Expr::List(
            items
                .iter()
                .map(|i| match see_through(i) {
                    Expr::Spread(x) => Expr::Spread(take(x, subs)),
                    other => *take(other, subs),
                })
                .collect::<Vec<_>>()
                .into(),
        ),
        Expr::Try(x) => Expr::Try(take(x, subs)),
        Expr::Assignment { target, value } => Expr::Assignment {
            target: target.clone(),
            value: take(value, subs),
        },
        other => other.clone(),
    }
}

/// Whether a call that names arguments gives each parameter without a
/// default one value, and no other. True of any call that names none.
fn named_arguments_fit(parameters: &[(String, bool)], arguments: &[Argument], piped: bool) -> bool {
    if arguments
        .iter()
        .all(|a| matches!(a, Argument::Positional(_)))
    {
        return true;
    }
    let positional = arguments
        .iter()
        .filter(|a| matches!(a, Argument::Positional(_)))
        .count()
        + piped as usize;
    let mut given: Vec<bool> = (0..parameters.len()).map(|i| i < positional).collect();
    for a in arguments {
        if let Argument::Named { name, .. } = a {
            match parameters
                .iter()
                .position(|(parameter, _)| parameter == name)
            {
                Some(i) if !given[i] => given[i] = true,
                _ => return false,
            }
        }
    }
    positional <= parameters.len()
        && parameters
            .iter()
            .zip(given)
            .all(|((_, has_default), given)| given || *has_default)
}

/// What the runtime must know of a function to make it a value: its name
/// (nothing for a lambda) and its parameters' names, a line each. A call
/// by name finds the parameters by theirs.
fn shape_of(name: Option<&str>, parameters: &[ast::Parameter]) -> String {
    shape(name, parameters.iter().map(|p| p.name.as_str()))
}

fn shape<'n>(name: Option<&'n str>, parameters: impl Iterator<Item = &'n str>) -> String {
    std::iter::once(name.unwrap_or(""))
        .chain(parameters)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Which parameters a function owns: one written once in its body, as
/// the first argument of a call (where it may be handed on).
fn owned_params_of(decl: &ast::FunctionDecl) -> Vec<bool> {
    owned_by_body(&decl.parameters, &decl.body)
}

/// Whether a lambda of these parameters and body takes its first argument
/// when the caller hands it over.
fn lambda_hands(parameters: &[ast::Parameter], body: &Expr) -> bool {
    !parameters.is_empty()
        && parameters[0].default_value.is_none()
        && owned_by_body(parameters, body)[0]
}

/// Which of these parameters `body` owns, by `owned_params_of`'s rule.
fn owned_by_body(parameters: &[ast::Parameter], body: &Expr) -> Vec<bool> {
    if parameters.is_empty() {
        return Vec::new();
    }
    let counts = name_counts(body);
    let json = std::cell::OnceCell::new();
    parameters
        .iter()
        .map(|p| {
            let Some(count) = counts.get(&p.name) else {
                return false;
            };
            let json = || json.get_or_init(|| serde_json::to_string(body).unwrap_or_default());
            let once = *count == 1
                && (json().contains(&format!(
                    "\"arguments\":[{{\"Positional\":{{\"Identifier\":\"{}\"}}",
                    p.name
                )) || json().contains(&format!(
                    "\"arguments\":[{{\"Positional\":{{\"LocalRef\":{{\"name\":\"{}\"",
                    p.name
                )));
            let mut points = Vec::new();
            once || (p.default_value.is_none()
                && handover_points(&p.name, body, &mut points)
                && !points.is_empty())
        })
        .collect()
}

/// Whether a top-level function takes its first argument when the runtime
/// hands it over (`OL_HAND0`), as `lambda_hands` for a lambda.
fn fn_hands(decl: &ast::FunctionDecl, owned: &[bool]) -> bool {
    !decl.parameters.is_empty()
        && decl.parameters.iter().all(|p| p.default_value.is_none())
        && owned[0]
}

/// Builtins that only read their first argument: a call of one on an
/// owned parameter lends it and keeps no hold of it.
const READS_FIRST: &[&str] = &[
    "map_get",
    "map_get_or",
    "map_get_in",
    "map_has_key",
    "map_len",
    "len",
    "contains",
    "first",
    "last",
];

/// Where `body`, a function's whole body, may hand its owned parameter
/// `p` over though it also reads `p`: the body is `f(p, ..)` or `p + ..`,
/// or an `if` whose condition only reads `p` and whose branches are such
/// bodies, `p` itself, or do not mention `p`. Every other use of `p` in
/// the call's other arguments, the `+`'s right side or a condition is a
/// read that keeps nothing of `p` (`READS_FIRST`, a field, an index), so
/// it runs before the hand-over and nothing reads `p` after. Pushes the
/// address of each handed-over `p` expression; false when the body has
/// another shape.
fn handover_points(p: &str, body: &Expr, points: &mut Vec<usize>) -> bool {
    let e = see_through(body);
    let has_points = matches!(
        e,
        Expr::Call { .. }
            | Expr::BinaryOp {
                op: BinaryOp::Add,
                ..
            }
            | Expr::If { .. }
    );
    if !mentions(e, p) {
        return true;
    }
    if !has_points {
        return names(e, p);
    }
    match e {
        Expr::Call { callee, arguments } => {
            let Some(Argument::Positional(first)) = arguments.first() else {
                return false;
            };
            if !names(first, p) || mentions(callee, p) {
                return false;
            }
            for a in &arguments[1..] {
                match a {
                    Argument::Positional(x) if only_reads(p, x) => {}
                    _ => return false,
                }
            }
            points.push(first as *const Expr as usize);
            true
        }
        Expr::BinaryOp {
            left,
            op: BinaryOp::Add,
            right,
        } => {
            if !names(left, p) || !only_reads(p, right) {
                return false;
            }
            points.push(&**left as *const Expr as usize);
            true
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            only_reads(p, condition)
                && handover_points(p, then_branch, points)
                && else_branch
                    .as_ref()
                    .is_none_or(|b| handover_points(p, b, points))
        }
        _ => false,
    }
}

/// Whether `e` is the name `p`.
fn names(e: &Expr, p: &str) -> bool {
    matches!(see_through(e), Expr::Identifier(n) | Expr::LocalRef { name: n, .. } if n == p)
}

/// Whether every use of `p` in `e` is a read that keeps nothing of it: a
/// field, an index, or the first argument of a `READS_FIRST` builtin.
/// Judged on `e`'s JSON, as `mentions` is: any other appearance of the
/// text `p` (a use, a field or key of that name) refuses.
fn only_reads(p: &str, e: &Expr) -> bool {
    fn unwrap_at(v: &serde_json::Value) -> &serde_json::Value {
        match v.get("At").and_then(|a| a.get("expr")) {
            Some(x) => unwrap_at(x),
            None => v,
        }
    }
    fn is_p(v: &serde_json::Value, p: &str) -> bool {
        let v = unwrap_at(v);
        v.get("Identifier").and_then(|n| n.as_str()) == Some(p)
            || v.get("LocalRef")
                .and_then(|l| l.get("name"))
                .and_then(|n| n.as_str())
                == Some(p)
    }
    fn walk(v: &serde_json::Value, p: &str) -> bool {
        match v {
            serde_json::Value::String(s) => s != p,
            serde_json::Value::Array(a) => a.iter().all(|x| walk(x, p)),
            serde_json::Value::Object(o) => {
                if let Some(f) = o.get("FieldAccess")
                    && f.get("object").is_some_and(|x| is_p(x, p))
                {
                    return f.get("field").and_then(|x| x.as_str()) != Some(p);
                }
                if let Some(i) = o.get("Index")
                    && i.get("object").is_some_and(|x| is_p(x, p))
                {
                    return i.get("index").is_none_or(|x| walk(x, p));
                }
                if let Some(c) = o.get("Call")
                    && let Some(serde_json::Value::Array(args)) = c.get("arguments")
                    && c.get("callee")
                        .map(unwrap_at)
                        .and_then(|x| x.get("Identifier"))
                        .and_then(|n| n.as_str())
                        .is_some_and(|n| READS_FIRST.contains(&n))
                    && args
                        .first()
                        .and_then(|a| a.get("Positional"))
                        .is_some_and(|x| is_p(x, p))
                {
                    return args[1..].iter().all(|x| walk(x, p));
                }
                o.iter().all(|(k, x)| k != p && walk(x, p))
            }
            _ => true,
        }
    }
    match serde_json::to_value(e) {
        Ok(v) => walk(&v, p),
        Err(_) => false,
    }
}
