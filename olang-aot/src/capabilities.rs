//! What a program is able to do: the capabilities it can reach, and the
//! lines that reach them.
//!
//! The walk starts at the top level of every module the program loads and
//! follows every function something reached names, through the names the
//! boxed back end resolved (`boxed::Loader`). A builtin counts where it is
//! *named*, called or not, so one passed as a value, imported under
//! another name, or read off a module held in a variable is never missed.
//! The answer errs one way only: it may list a capability the program
//! never uses (a branch never taken), and never leaves out one it can.
//!
//! What it cannot see makes every capability reachable (`Profile::any`):
//! code made or loaded at run time (`meta.eval`, `runtime.load_module`),
//! a project's Rust extensions, and a builtin nobody has classified.
//!
//! The classification starts from the engine's own (`olang::effects`,
//! what `olang caps` and `--deny` go by) and adds what the gate does not
//! police: clocks, randomness, windows, the clipboard, sound, and files
//! reached through a builtin of another module. Printing, reading
//! standard input and the terminal are not capabilities here. Nor is what
//! olang's runtime does for itself (its `OLANG_*` settings, the source it
//! quotes in an error report).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use olang::ast::{
    self, Argument, Expr, Pattern, ShareDecl, Statement, TemplatePart, UseDecl, UseItem,
};
use olang::caps::CapUse;

use crate::boxed::{FnId, Loader, ModId, Name, pattern_names};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    Network,
    FilesRead,
    FilesWrite,
    /// Starting or stopping processes, this one included. A process it
    /// starts is not held to the profile.
    Processes,
    Environment,
    Database,
    Clipboard,
    Windows,
    /// Sound, the microphone and game controllers.
    Devices,
    Time,
    Randomness,
}

use Capability::*;

impl Capability {
    pub const ALL: [Capability; 11] = [
        Network,
        FilesRead,
        FilesWrite,
        Processes,
        Environment,
        Database,
        Clipboard,
        Windows,
        Devices,
        Time,
        Randomness,
    ];

    pub fn named(name: &str) -> Option<Capability> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    /// Its name in the profile.
    pub fn name(self) -> &'static str {
        match self {
            Network => "network",
            FilesRead => "files_read",
            FilesWrite => "files_write",
            Processes => "processes",
            Environment => "environment",
            Database => "database",
            Clipboard => "clipboard",
            Windows => "windows",
            Devices => "devices",
            Time => "time",
            Randomness => "randomness",
        }
    }
}

/// Where a program names a builtin.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    pub file: String,
    pub line: u32,
    /// The function it is in; empty at a module's top level.
    pub function: String,
    /// The builtin (`http.get`), or the module when all of it is at hand
    /// (`fs.*`).
    pub builtin: String,
}

/// What a program can reach.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    /// Where something makes every capability reachable.
    pub any: BTreeSet<Site>,
    sites: BTreeMap<Capability, BTreeSet<Site>>,
    /// olang's modules the program can call, whatever they do.
    modules: BTreeSet<String>,
    /// The program can reach what the lean runtime leaves out or answers
    /// differently (`needs_whole_engine`).
    pub whole_engine: bool,
}

impl Profile {
    pub fn reaches(&self, capability: Capability) -> bool {
        !self.any.is_empty() || self.sites.contains_key(&capability)
    }

    /// Whether the program can call a function of olang's module `name`.
    pub fn reaches_module(&self, name: &str) -> bool {
        !self.any.is_empty() || self.modules.contains(name)
    }

    /// The lines that reach `capability` by name. Empty when nothing does,
    /// which still leaves it reachable if `any` is not empty.
    pub fn sites(&self, capability: Capability) -> impl Iterator<Item = &Site> {
        self.sites.get(&capability).into_iter().flatten()
    }

    /// What the program reaches beyond `allowed`, with a line for each;
    /// None when that is nothing.
    pub fn beyond(&self, allowed: &[Capability]) -> Option<String> {
        let more: Vec<Capability> = Capability::ALL
            .into_iter()
            .filter(|c| self.reaches(*c) && !allowed.contains(c))
            .collect();
        if more.is_empty() {
            return None;
        }
        let names = |of: &[Capability]| of.iter().map(|c| c.name()).collect::<Vec<_>>().join(", ");
        let may = if allowed.is_empty() {
            "nothing".into()
        } else {
            names(allowed)
        };
        let mut out = format!(
            "the program may reach {may}, and it can reach {} too:",
            names(&more)
        );
        let mut say = |what: &str, site: &Site| {
            out += &format!(
                "\n  {what}: {}:{} names `{}`",
                site.file, site.line, site.builtin
            )
        };
        if let Some(site) = self.any.iter().next() {
            say("everything", site);
        }
        for c in more {
            if let Some(site) = self.sites(c).next() {
                say(c.name(), site);
            }
        }
        Some(out)
    }

    /// The profile as `build` writes it beside the binary.
    pub fn to_json(&self, program: &str) -> String {
        let site = |s: &Site| {
            let mut o = serde_json::json!({ "file": s.file, "line": s.line, "builtin": s.builtin });
            if !s.function.is_empty() {
                o["function"] = s.function.clone().into();
            }
            o
        };
        let mut capabilities = serde_json::Map::new();
        for c in Capability::ALL {
            let sites: Vec<_> = self.sites(c).map(site).collect();
            capabilities.insert(
                c.name().into(),
                serde_json::json!({ "reachable": self.reaches(c), "sites": sites }),
            );
        }
        let doc = serde_json::json!({
            "format": 1,
            "kind": "capabilities",
            "program": program,
            "any_code": self.any.iter().map(site).collect::<Vec<_>>(),
            "capabilities": capabilities,
        });
        serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n"
    }
}

// --------------------------------------------------------------- builtins

/// What naming a builtin makes reachable.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Effect {
    Only(&'static [Capability]),
    /// Anything at all.
    Any,
}

const NONE: Effect = Effect::Only(&[]);

/// Modules of olang's that compute and touch nothing outside the program.
/// The data stack's file readers and writers are the engine's to name
/// (`effects::classify`), which is asked first.
const PURE_MODULES: &[&str] = &[
    "__peg", "base64", "bigint", "bytes", "cancel", "caps", "cell", "col", "compress", "csv",
    "json", "learn", "mat", "math", "md", "ods", "plot", "pmap", "psorted", "pvec", "re", "shared",
    "stats", "str", "toml", "value", "vec", "vt", "weak",
    // only a browser has a page; natively every call is refused
    "dom", // the terminal, as standard output is
    "tty",
];

/// Modules an olang has only with some Cargo features. This compiler's
/// own olang is built without them, so its module list lacks them; the
/// runtime a program links may not.
pub(crate) const FEATURE_MODULES: &[&str] = &["gui", "toad", "re"];

/// What `full` (`fs.read_file`, or a name without a module) can do. A
/// builtin of a module that can touch the world and is not named here can
/// do anything, so one the engine gains is over-reported until it is
/// classified (`every_builtin_is_classified` fails then).
fn effect(full: &str) -> Effect {
    use Effect::*;
    const FILES: &[Capability] = &[FilesRead, FilesWrite];
    let (module, function) = full.split_once('.').unwrap_or(("", full));
    match (module, function) {
        ("meta", "eval") | ("runtime", "load_module") => return Any,
        // `db.open` makes the file it names, and SQL's ATTACH opens any
        ("db", _) => return Only(&[Database, FilesRead, FilesWrite]),
        // a response's `body_file` is read here
        ("http", "serve") => return Only(&[Network, FilesRead]),
        ("asset", _) => return Only(&[FilesRead]),
        ("testing", "snapshot" | "snapshot_dir" | "snapshot_failed") => return Only(FILES),
        // a world runs the program files it is given, sealed from the
        // real network, files, clock and processes
        ("sim", _) => return Only(&[FilesRead]),
        ("time", _) => return Only(&[Time]),
        ("dates", "now" | "utc_now" | "today" | "stamp" | "stamp_ms") => return Only(&[Time]),
        // a wait with a limit, and how long a thread has run, tell time
        ("chan", "recv_timeout" | "ask" | "stat") => return Only(&[Time]),
        ("task", "join_timeout" | "list" | "parked" | "watch") => return Only(&[Time]),
        ("random", _) => return Only(&[Randomness]),
        (
            "crypto",
            "random_bytes" | "random_hex" | "encrypt_aes" | "encrypt_rsa" | "generate_key_pair"
            | "ed25519_key_pair" | "hash_password",
        ) => return Only(&[Randomness]),
        // these parse a whole program, whose macros are read from the
        // files its `use`s name
        ("meta", "lit" | "fresh" | "tokens" | "highlight") => return NONE,
        ("meta", _) => return Only(&[FilesRead]),
        ("runtime", "heap_write" | "on_crash") => return Only(FILES),
        (
            "runtime",
            "profile_start" | "profile_stop" | "profile_live_start" | "profile_live_stop",
        ) => {
            return Only(&[FilesRead, FilesWrite, Time]);
        }
        ("runtime", "build" | "code_layer" | "wasm") => return Only(&[FilesRead]),
        ("runtime", "call_budget") => return Only(&[Time]),
        (
            "runtime",
            "features" | "version" | "memory" | "heap" | "heap_start" | "heap_stop" | "heap_diff"
            | "collect" | "unload_module" | "module_grant" | "module_permits" | "call_cancellable"
            | "last_error" | "shape" | "bind" | "preset",
        ) => return NONE,
        (
            "os",
            "stdin" | "stdin_lines" | "read_line" | "is_tty" | "stdin_is_tty" | "flush"
            | "path_separator" | "on_interrupt" | "interrupted" | "on_shutdown" | "reset_interrupt",
        ) => return NONE,
        (
            "os",
            "args" | "cwd" | "exe_path" | "pid" | "os_type" | "arch" | "family" | "temp_dir"
            | "color_enabled",
        ) => {
            return Only(&[Environment]);
        }
        (
            "gui",
            "clipboard_read"
            | "clipboard_write"
            | "clipboard_image"
            | "clipboard_write_image"
            | "primary_read"
            | "primary_write",
        ) => return Only(&[Clipboard]),
        ("gui", "capture" | "movie") => return Only(&[Windows, FilesRead, FilesWrite]),
        // a window draws pictures and fonts by path, and its text fields
        // cut, copy and paste
        ("gui", _) => return Only(&[Windows, FilesRead, Clipboard]),
        (
            "toad",
            "audio" | "sound" | "sound_info" | "play" | "stop" | "tune" | "volume" | "listen"
            | "tape",
        ) => {
            return Only(&[Devices, FilesRead]);
        }
        // input is the window's and the controllers'; the rest may draw
        ("toad", _) => return Only(&[Windows, Devices, FilesRead]),
        _ => {}
    }
    match olang::effects::classify(full) {
        olang::effects::Effects { cap: Some(cap), .. } => match cap {
            CapUse::FsRead => Only(&[FilesRead]),
            CapUse::FsWrite => Only(FILES),
            CapUse::Net => Only(&[Network]),
            CapUse::Db => Only(&[Database, FilesRead, FilesWrite]),
            CapUse::Proc => Only(&[Processes]),
            CapUse::Env => Only(&[Environment]),
        },
        _ if PURE_MODULES.contains(&module) => NONE,
        _ => match module {
            // no builtin without a module touches anything but the output
            "" => NONE,
            "fs" if matches!(
                function,
                "join" | "basename" | "dirname" | "ext" | "next_chunk"
            ) =>
            {
                NONE
            }
            "http" if matches!(function, "encode_query" | "decode_query" | "parse_url") => NONE,
            "dates" if PURE_DATES.contains(&function) => NONE,
            "chan"
                if matches!(
                    function,
                    "new" | "bounded" | "send" | "recv" | "try_recv" | "close" | "on_drop"
                ) =>
            {
                NONE
            }
            "task"
                if matches!(
                    function,
                    "join" | "interrupt" | "set_qos" | "qos" | "set_parallelism"
                ) =>
            {
                NONE
            }
            "testing"
                if function.starts_with("assert_")
                    || matches!(function, "fail" | "test_summary" | "reset_tests") =>
            {
                NONE
            }
            "crypto" if PURE_CRYPTO.contains(&function) => NONE,
            _ => Any,
        },
    }
}

const PURE_DATES: &[&str] = &[
    "date",
    "datetime",
    "time",
    "parse",
    "parse_date",
    "parse_datetime",
    "parse_time",
    "format_date",
    "format_datetime",
    "format_time",
    "add_days",
    "add_weeks",
    "add_months",
    "add_years",
    "diff_days",
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "weekday",
    "iso_weekday",
    "is_leap_year",
    "days_in_month",
    "timestamp",
    "timestamp_s",
    "from_timestamp",
    "from_timestamp_s",
    "epoch_day",
    "from_epoch_day",
    "start_of_week",
    "start_of_month",
];

const PURE_CRYPTO: &[&str] = &[
    "md5",
    "sha1",
    "sha256",
    "sha512",
    "xxh3",
    "blake3",
    "hmac_sha256",
    "hmac_sha512",
    "verify_password",
    "hex_encode",
    "hex_decode",
    "secure_compare",
    "decrypt_aes",
    "decrypt_rsa",
    "derive_key",
    "export_public_key",
    "import_public_key",
    "sign_data",
    "verify_signature",
    "ed25519_public_key",
    "ed25519_sign",
    "ed25519_verify",
];

/// Whether `full` needs the engine the lean runtime is not: `gui` and
/// `toad` (sound and controllers are `toad`'s) are left out of it;
/// `runtime` and `meta` answer by the engine's features and modules, or
/// run code this compiler never sees; `fs.trash` uses AppKit on macOS.
fn needs_whole_engine(full: &str) -> bool {
    full == "fs.trash"
        || matches!(
            full.split_once('.'),
            Some(("gui" | "toad" | "runtime" | "meta", _))
        )
}

pub(crate) fn is_module(name: &str) -> bool {
    FEATURE_MODULES.contains(&name) || olang::stdlib::native_members().contains_key(name)
}

/// The functions of module `name`; None when this olang does not have it.
pub(crate) fn members(name: &str) -> Option<&'static Vec<String>> {
    olang::stdlib::native_members().get(name)
}

/// The builtins `value.method` can be on a value of olang's own (a Frame
/// from `db.query_frame` has `write_csv`, which is `ods.write_csv`). A
/// generator's methods are left out: making it (`random.rng`) counted.
fn method_builtins(method: &str) -> Vec<&'static str> {
    let kinds = (0..u16::BITS)
        .filter_map(|bit| olang::native_sig::kind_name(1 << bit))
        .chain(["Expr"]);
    let mut out: Vec<&'static str> = kinds
        .filter_map(|kind| {
            olang::native_sig::method_target(olang::native_sig::home_of(kind)?, kind, method)
        })
        .filter(|full| !full.starts_with("random."))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

// ------------------------------------------------------------------- walk

/// The profile of the program `loader` loaded.
pub(crate) fn profile(loader: &Loader) -> Profile {
    let mut w = Walk {
        ld: loader,
        profile: Profile::default(),
        imported: HashMap::new(),
        methods: HashMap::new(),
        seen: HashSet::new(),
        queue: Vec::new(),
        module: 0,
        function: String::new(),
        line: 0,
        scopes: Vec::new(),
    };
    for u in &loader.olang_uses {
        w.imported_names(u);
    }
    // its crates run as the program starts, and Rust can do anything
    for name in &loader.extension_modules {
        w.profile.any.insert(Site {
            file: "olang.toml".into(),
            line: 0,
            function: String::new(),
            builtin: format!("[extensions] {name}"),
        });
        w.profile.whole_engine = true;
    }
    for (m, module) in loader.mods.iter().enumerate() {
        w.module = m;
        w.function.clear();
        w.line = 0;
        w.scopes.clear();
        for st in &module.statements {
            w.top_statement(st);
        }
    }
    while let Some(f) = w.queue.pop() {
        let info = &loader.funcs[f];
        w.module = info.module;
        w.function = info.decl.name.clone();
        w.line = info.line;
        w.scopes.clear();
        w.function_body(&info.decl.parameters, &info.decl.body);
    }
    w.profile
}

/// What a name in a block stands for: a value of the program's (None), or
/// what a `use` in the block brought in.
type Local = Option<Name>;

struct Walk<'a> {
    ld: &'a Loader,
    profile: Profile,
    /// Names `use fs { read_file as slurp }` binds, and the builtins they
    /// are. Every module's together: the runtime's interpreters are given
    /// all of them.
    imported: HashMap<String, BTreeSet<String>>,
    /// `method_builtins`, by method.
    methods: HashMap<String, Vec<&'static str>>,
    /// Functions reached, and those still to walk.
    seen: HashSet<FnId>,
    queue: Vec<FnId>,
    module: ModId,
    function: String,
    line: u32,
    /// The blocks around the code being walked, innermost last. Empty at
    /// a module's top level, whose names are the module's scope.
    scopes: Vec<HashMap<String, Local>>,
}

impl Walk<'_> {
    fn imported_names(&mut self, u: &UseDecl) {
        // `fs`, or `std.fs`
        let Some(module) = u.path.last() else { return };
        for item in &u.items {
            match item {
                UseItem::Wildcard => {
                    for name in members(module).into_iter().flatten() {
                        self.imported
                            .entry(name.clone())
                            .or_default()
                            .insert(format!("{module}.{name}"));
                    }
                }
                _ => {
                    if let (Some(source), Some(bound)) = (item.source_name(), item.bound_name()) {
                        self.imported
                            .entry(bound.to_string())
                            .or_default()
                            .insert(format!("{module}.{source}"));
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------- names

    fn builtin(&mut self, full: &str) {
        self.profile.whole_engine |= needs_whole_engine(full);
        self.reach(full, effect(full));
    }

    fn reach(&mut self, shown: &str, effect: Effect) {
        if let Some((module, _)) = shown.split_once('.') {
            self.profile.modules.insert(module.to_string());
        }
        let capabilities = match effect {
            Effect::Only([]) => return,
            Effect::Only(some) => some,
            Effect::Any => &[],
        };
        let site = Site {
            file: self.ld.mods[self.module].display.clone(),
            line: crate::report::line_of(self.line),
            function: self.function.clone(),
            builtin: shown.to_string(),
        };
        if effect == Effect::Any {
            self.profile.whole_engine = true;
            self.profile.any.insert(site.clone());
        }
        for c in capabilities {
            self.profile
                .sites
                .entry(*c)
                .or_default()
                .insert(site.clone());
        }
    }

    /// All of a module of olang's: it is a value here, and any of its
    /// functions may be read off it.
    fn whole_module(&mut self, name: &str) {
        let shown = format!("{name}.*");
        self.profile.whole_engine |= needs_whole_engine(&shown);
        match members(name) {
            Some(functions) => {
                for f in functions {
                    self.reach(&shown, effect(&format!("{name}.{f}")));
                }
            }
            // one only the runtime has: what its functions do at most
            None => {
                for f in ["*", "audio", "clipboard_read", "capture"] {
                    self.reach(&shown, effect(&format!("{name}.{f}")));
                }
            }
        }
    }

    /// `name`, then the fields read off it (`stats.norm.cdf`).
    fn name(&mut self, name: &str, fields: &[&str]) {
        let local = self.scopes.iter().rev().find_map(|s| s.get(name)).cloned();
        match local {
            Some(None) => self.value_fields(fields),
            Some(Some(n)) => self.resolved(&n, name, fields, 0),
            None => match self.ld.mods[self.module].scope.get(name).cloned() {
                Some(n) => {
                    // above its declaration, a module's own function of
                    // this name is still olang's module (`Gen::read`)
                    if matches!(n, Name::Func(_)) && self.scopes.is_empty() && is_module(name) {
                        self.ambient(name, fields);
                    }
                    self.resolved(&n, name, fields, 0);
                    // one that an import binds too, before or after the
                    // file does, or olang
                    let other = self
                        .ld
                        .rebound
                        .get(&(self.module, name.to_string()))
                        .map(|r| r.values.clone());
                    if let Some(values) = other {
                        values
                            .iter()
                            .for_each(|n| self.resolved(n, name, fields, 0));
                        self.ambient(name, fields);
                    }
                }
                None => self.ambient(name, fields),
            },
        }
    }

    fn resolved(&mut self, n: &Name, name: &str, fields: &[&str], depth: usize) {
        match n {
            Name::Func(f) => {
                self.function_reached(*f);
                self.value_fields(fields);
            }
            // its value was walked where it is bound
            Name::Global(_) => self.value_fields(fields),
            Name::Interp | Name::Variant(_) => self.ambient(name, fields),
            Name::Olang(module, member) => {
                self.builtin(&format!("{module}.{member}"));
                self.value_fields(fields);
            }
            // modules may share each other in a ring
            Name::Module(_) if depth > 16 => {}
            Name::Module(m) => {
                let module = &self.ld.mods[*m];
                match fields.split_first() {
                    Some((field, rest)) => {
                        let found = module
                            .exports
                            .get(*field)
                            .or_else(|| module.scope.get(*field))
                            .cloned();
                        if let Some(n) = found {
                            self.resolved(&n, field, rest, depth + 1);
                        }
                    }
                    None => {
                        let shared: Vec<_> = module
                            .exports
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
                        for (k, n) in shared {
                            self.resolved(&n, &k, &[], depth + 1);
                        }
                    }
                }
            }
        }
    }

    /// A name the program does not bind: olang's. (`collections`, which
    /// loads itself when named, is olang source that touches nothing.)
    fn ambient(&mut self, name: &str, fields: &[&str]) {
        for full in self.imported.get(name).cloned().unwrap_or_default() {
            self.builtin(&full);
        }
        if is_module(name) {
            match fields.first() {
                Some(function) => self.builtin(&format!("{name}.{function}")),
                None => self.whole_module(name),
            }
        } else {
            self.builtin(name);
            self.value_fields(fields);
        }
    }

    /// Fields read off a value, which may be one of olang's own.
    fn value_fields(&mut self, fields: &[&str]) {
        for field in fields {
            let builtins = match self.methods.get(*field) {
                Some(b) => b.clone(),
                None => {
                    let b = method_builtins(field);
                    self.methods.insert(field.to_string(), b.clone());
                    b
                }
            };
            for full in builtins {
                self.builtin(full);
            }
        }
    }

    fn function_reached(&mut self, f: FnId) {
        if self.seen.insert(f) {
            self.queue.push(f);
        }
    }

    fn bind(&mut self, name: &str, what: Local) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), what);
        }
    }

    // ---------------------------------------------------------------- code

    fn function_body(&mut self, parameters: &[ast::Parameter], body: &Expr) {
        self.scopes.push(HashMap::new());
        for p in parameters {
            if let Some(default) = &p.default_value {
                self.expr(default);
            }
            self.bind(&p.name, None);
        }
        self.expr(body);
        self.scopes.pop();
    }

    fn method_bodies(&mut self, owner: &str, methods: &[ast::FunctionDecl]) {
        let outer = self.function.clone();
        for m in methods {
            self.function = format!("{owner}.{}", m.name);
            self.function_body(&m.parameters, &m.body);
        }
        self.function = outer;
    }

    /// A statement of a module's top level: its functions are walked when
    /// something names them. A method is reached by the type of a value,
    /// which is not known here, so all of them are.
    fn top_statement(&mut self, st: &Statement) {
        match st {
            Statement::Located { line, stmt, .. } => {
                self.line = *line;
                self.top_statement(stmt);
            }
            Statement::FunctionDecl(_) | Statement::ShareDecl(ShareDecl::Function(_)) => {}
            other => self.statement(other),
        }
    }

    fn statement(&mut self, st: &Statement) {
        match st {
            Statement::Located { line, stmt, .. } => {
                self.line = *line;
                self.statement(stmt);
            }
            Statement::Expression(e) => self.expr(e),
            Statement::LetDecl(d) | Statement::ShareDecl(ShareDecl::Let(d)) => {
                // its value first: `let time = time.now_ms()` reads olang's
                if let Some(value) = &d.value {
                    self.expr(value);
                }
                self.pattern(&d.pattern);
            }
            Statement::FunctionDecl(f) | Statement::ShareDecl(ShareDecl::Function(f)) => {
                self.bind(&f.name, None);
                self.function_body(&f.parameters, &f.body);
            }
            Statement::UseDecl(u) => self.use_decl(u, false),
            Statement::ShareDecl(ShareDecl::Use(u)) => self.use_decl(u, true),
            Statement::ImplDecl(i) | Statement::ShareDecl(ShareDecl::Impl(i)) => {
                self.method_bodies(&i.type_name, &i.methods)
            }
            Statement::TraitDecl(t) | Statement::ShareDecl(ShareDecl::Trait(t)) => {
                let outer = self.function.clone();
                for m in &t.methods {
                    if let Some(body) = &m.default_body {
                        self.function = format!("{}.{}", t.name, m.name);
                        self.function_body(&m.parameters, body);
                    }
                }
                self.function = outer;
            }
            // a type holds no code, and a binary runs no tests
            Statement::TypeDecl(_)
            | Statement::ErrorTypeDecl(_)
            | Statement::ShareDecl(ShareDecl::Type(_))
            | Statement::TestDecl(_) => {}
            // expanded before this by the parser; one left over is code
            // nobody has seen
            Statement::MetaFnDecl { .. } | Statement::DecoratedDecl { .. } => {
                self.reach("macro", Effect::Any)
            }
        }
    }

    fn use_decl(&mut self, u: &UseDecl, shared: bool) {
        let key = (self.module, u.clone());
        if let Some(names) = self.ld.nested_uses.get(&key).cloned() {
            for import in names {
                self.bind(&import.name, Some(import.value));
            }
        }
        let module = match u.path.as_slice() {
            [module] => module,
            [std, module] if std == "std" => module,
            _ => return,
        };
        if self.ld.uses.contains_key(&(self.module, u.path.clone())) || !is_module(module) {
            return;
        }
        // `use fs as f`: what is read through `f` is not followed
        if u.alias.is_some() {
            self.whole_module(module);
        }
        // a builtin taken by name counts here too: another module may take
        // it from this one under a third name
        for item in &u.items {
            match item.source_name() {
                Some(name) => self.builtin(&format!("{module}.{name}")),
                None if shared || members(module).is_none() => self.whole_module(module),
                // each name counts where it is read
                None => {}
            }
        }
    }

    /// Bind a pattern's names, and walk its guards.
    fn pattern(&mut self, p: &Pattern) {
        for name in pattern_names(p) {
            self.bind(&name, None);
        }
        self.guards(p);
    }

    fn guards(&mut self, p: &Pattern) {
        match p {
            Pattern::Guarded { pattern, guard } => {
                self.guards(pattern);
                self.expr(guard);
            }
            Pattern::List { patterns, .. }
            | Pattern::Tuple(patterns)
            | Pattern::EnumVariant { patterns, .. }
            | Pattern::Or {
                alternatives: patterns,
            } => patterns.iter().for_each(|q| self.guards(q)),
            Pattern::Ok(q) | Pattern::Err(q) => self.guards(q),
            Pattern::Struct { field_patterns, .. }
            | Pattern::AnonymousStruct { field_patterns } => {
                field_patterns.iter().for_each(|(_, q)| self.guards(q))
            }
            Pattern::Range { start, end, .. } => {
                self.guards(start);
                self.guards(end);
            }
            Pattern::Literal(_) | Pattern::Identifier(_) | Pattern::Wildcard | Pattern::Rest(_) => {
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::MacroCall { .. } => self.reach("macro", Effect::Any),
            Expr::Integer(_)
            | Expr::Float(_)
            | Expr::String(_)
            | Expr::Boolean(_)
            | Expr::RawString(_)
            | Expr::Continue => {}
            Expr::List(items) => items.iter().for_each(|x| self.expr(x)),
            Expr::Tuple(items) => items.iter().for_each(|x| self.expr(x)),
            Expr::Identifier(name) | Expr::LocalRef { name, .. } => self.name(name, &[]),
            Expr::FieldAccess { .. } => self.field_access(e),
            Expr::LocalAssign { value, .. } | Expr::Assignment { value, .. } => self.expr(value),
            Expr::Call { callee, arguments } => {
                self.expr(callee);
                for a in arguments {
                    match a {
                        Argument::Positional(x) | Argument::Named { value: x, .. } => self.expr(x),
                    }
                }
            }
            Expr::Lambda {
                parameters, body, ..
            } => self.function_body(parameters, body),
            Expr::Pipeline { left, right }
            | Expr::BinaryOp { left, right, .. }
            | Expr::BitwiseOp { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            Expr::Match { value, arms } => {
                self.expr(value);
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    self.pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.expression);
                    self.scopes.pop();
                }
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expr(condition);
                self.expr(then_branch);
                if let Some(x) = else_branch {
                    self.expr(x);
                }
            }
            Expr::Range { start, end, .. } => {
                self.expr(start);
                self.expr(end);
            }
            Expr::Block(statements) => {
                self.scopes.push(HashMap::new());
                statements.iter().for_each(|st| self.statement(st));
                self.scopes.pop();
            }
            Expr::UnaryOp { operand, .. } => self.expr(operand),
            Expr::StructLiteral(s) => s.fields.iter().for_each(|f| self.expr(&f.value)),
            Expr::AnonymousObject { fields } => fields.iter().for_each(|f| self.expr(&f.value)),
            Expr::MapLiteral { entries } => {
                for entry in entries {
                    self.expr(&entry.key);
                    self.expr(&entry.value);
                }
            }
            Expr::ResultOk(x)
            | Expr::ResultErr(x)
            | Expr::Try(x)
            | Expr::Spawn(x)
            | Expr::Spread(x)
            | Expr::Rest(x)
            | Expr::Loop { body: x }
            | Expr::At { expr: x, .. } => self.expr(x),
            Expr::Break(x) | Expr::Return(x) => {
                if let Some(x) = x {
                    self.expr(x);
                }
            }
            Expr::ForLoop {
                variable,
                iterable,
                body,
            }
            | Expr::ParForLoop {
                variable,
                iterable,
                body,
            } => {
                self.expr(iterable);
                self.scopes.push(HashMap::new());
                self.bind(variable, None);
                self.expr(body);
                self.scopes.pop();
            }
            Expr::WhileLoop { condition, body } => {
                self.expr(condition);
                self.expr(body);
            }
            Expr::Index { object, index } => {
                self.expr(object);
                self.expr(index);
            }
            Expr::TemplateString { parts } => {
                for part in parts {
                    if let TemplatePart::Interpolation(x) = part {
                        self.expr(x);
                    }
                }
            }
            Expr::AssertEq {
                actual, expected, ..
            }
            | Expr::AssertNe {
                actual, expected, ..
            } => {
                self.expr(actual);
                self.expr(expected);
            }
            Expr::Assert { condition: x, .. }
            | Expr::AssertTrue { expression: x, .. }
            | Expr::AssertFalse { expression: x, .. } => self.expr(x),
        }
    }

    /// `a.b.c`: the fields, from the name they are read off.
    fn field_access(&mut self, e: &Expr) {
        let mut fields = Vec::new();
        let mut object = e;
        loop {
            match object {
                Expr::FieldAccess {
                    object: inner,
                    field,
                } => {
                    fields.push(field.as_str());
                    object = inner;
                }
                Expr::At { expr, .. } => object = expr,
                _ => break,
            }
        }
        fields.reverse();
        match object {
            Expr::Identifier(name) | Expr::LocalRef { name, .. } => self.name(name, &fields),
            other => {
                self.expr(other);
                self.value_fields(&fields);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_of(files: &[(&str, &str)]) -> Profile {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("olang-aot-caps-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let out = crate::compile(&dir.join(files[0].0), files[0].1);
        let _ = std::fs::remove_dir_all(&dir);
        match out {
            Ok(o) => o.capabilities,
            Err(e) => panic!("{e}"),
        }
    }

    /// The capabilities `source` reaches, by name.
    fn reached(source: &str) -> Vec<&'static str> {
        names(&profile_of(&[("main.ol", source)]))
    }

    fn names(p: &Profile) -> Vec<&'static str> {
        Capability::ALL
            .into_iter()
            .filter(|c| p.reaches(*c))
            .map(Capability::name)
            .collect()
    }

    #[test]
    fn every_builtin_is_classified() {
        let mut unknown = Vec::new();
        // `__ods_test` is in the engine's own debug builds only
        for (module, functions) in olang::stdlib::native_members()
            .iter()
            .filter(|(m, _)| *m != "__ods_test")
        {
            for f in functions {
                let full = format!("{module}.{f}");
                let meant = matches!(full.as_str(), "meta.eval" | "runtime.load_module");
                if effect(&full) == Effect::Any && !meant {
                    unknown.push(full.clone());
                }
                // and nothing the engine calls an effect is called none
                let engine = olang::effects::classify(&full);
                let waits = matches!(module.as_str(), "chan" | "task" | "os");
                if (engine.cap.is_some() || engine.recorded) && effect(&full) == NONE && !waits {
                    unknown.push(format!("{full} (the engine says it has an effect)"));
                }
            }
        }
        unknown.sort();
        assert!(
            unknown.is_empty(),
            "classify these in `effect`: {unknown:?}"
        );
    }

    #[test]
    fn a_program_that_only_computes_reaches_nothing() {
        // typed, then boxed
        assert!(reached("println(1 + 2)\n").is_empty());
        assert!(
            reached(
                "println(json.stringify(#{ \"a\": [1, 2] }))\nprintln(fs.join(\"a\", \"b\"))\n"
            )
            .is_empty()
        );
        assert!(reached("use collections\nuse gg\nuse cli\nprintln(1)\n").is_empty());
    }

    #[test]
    fn a_call_is_listed_with_its_line_and_function() {
        let p = profile_of(&[(
            "main.ol",
            "fn load(p) = {\n    let t = fs.read_file(p)\n    t\n}\nprintln(load(\"x\"))\n",
        )]);
        assert_eq!(names(&p), ["files_read"]);
        let site = p.sites(FilesRead).next().unwrap();
        assert_eq!((site.file.as_str(), site.line), ("main.ol", 2));
        assert_eq!(
            (site.function.as_str(), site.builtin.as_str()),
            ("load", "fs.read_file")
        );
        // a body on its function's own line, whose place has a column
        let p = profile_of(&[(
            "main.ol",
            "fn load(p) = fs.read_file(p)\nprintln(load(\"x\"))\n",
        )]);
        assert_eq!(p.sites(FilesRead).next().unwrap().line, 1);
    }

    #[test]
    fn a_policy_refuses_what_it_does_not_name() {
        let p = profile_of(&[(
            "main.ol",
            "println(fs.read_file(\"x\"))\nprintln(time.monotonic())\n",
        )]);
        assert_eq!(p.beyond(&[FilesRead, Time, Network]), None);
        let refused = p.beyond(&[FilesRead]).unwrap();
        assert!(
            refused.contains("time: main.ol:2 names `time.monotonic`")
                && !refused.contains("main.ol:1"),
            "{refused}"
        );
    }

    #[test]
    fn a_function_nothing_names_is_not_reached() {
        assert!(reached("fn unused() = http.get(\"http://x\")\nprintln([1, \"a\"])\n").is_empty());
        assert_eq!(
            reached("fn used() = http.get(\"http://x\")\nlet fs_ = [used]\nprintln(len(fs_))\n"),
            ["network"]
        );
    }

    #[test]
    fn builtins_under_other_names_are_found() {
        for source in [
            "use os { get_env as look }\nprintln(look(\"A\"))\n",
            "use os { * }\nprintln(get_env(\"A\"))\n",
            "let look = os.get_env\nprintln(look(\"A\"))\n",
            "println(map([\"A\"], os.get_env))\n",
            "println(\"A\" |> os.get_env)\n",
            "println(`${os.get_env(\"A\")}`)\n",
            "fn f() = {\n    use os { get_env as look }\n    look(\"A\")\n}\nprintln(f())\n",
            "use std.os { get_env as look }\nprintln(look(\"A\"))\n",
            "use std.os\nprintln(os.get_env(\"A\"))\n",
            "fn f() = {\n    use os { * }\n    get_env(\"A\")\n}\nprintln(f())\n",
            "type T = { a: Int }\ntrait Look { fn look(self) }\nimpl Look for T { fn look(self) = os.get_env(\"A\") }\nprintln(T { a: 1 }.look())\n",
        ] {
            assert_eq!(reached(source), ["environment"], "{source}");
        }
    }

    #[test]
    fn a_module_held_as_a_value_is_all_of_it() {
        for source in [
            "let files = fs\nprintln(files.read_file(\"x\"))\n",
            "println(map_get(fs, \"write_file\"))\n",
            "let { read_file } = fs\nprintln(read_file(\"x\"))\n",
        ] {
            assert_eq!(reached(source), ["files_read", "files_write"], "{source}");
        }
    }

    #[test]
    fn builtins_passed_on_by_a_module_are_found() {
        let main = "use lib { slurp as take, http_of }\nprintln(take(\"x\"))\nprintln(http_of())\n";
        let lib = "share let slurp = fs.read_file\nshare fn http_of() = http.get(\"http://x\")\nshare fn other() = os.exec(\"ls\")\n";
        assert_eq!(
            names(&profile_of(&[("main.ol", main), ("lib.ol", lib)])),
            ["network", "files_read"]
        );
        // the module itself as a value brings all it shares
        let main = "use lib\nlet held = lib\nprintln(held.slurp(\"x\"))\n";
        assert_eq!(
            names(&profile_of(&[("main.ol", main), ("lib.ol", lib)])),
            ["network", "files_read", "processes"]
        );
        let passed_on = "share use os { get_env }\n";
        let main = "use lib { get_env as look }\nprintln(look(\"A\"))\n";
        assert_eq!(
            names(&profile_of(&[("main.ol", main), ("lib.ol", passed_on)])),
            ["environment"]
        );
    }

    #[test]
    fn a_method_of_a_native_value_is_its_builtin() {
        let source = "let save = (f) => f.write_csv(\"out.csv\")\nprintln(save(ods.frame(#{ \"a\": [1] })))\n";
        assert_eq!(reached(source), ["files_read", "files_write"]);
    }

    #[test]
    fn a_local_named_as_a_module_is_not_the_module() {
        assert!(
            reached(
                "fn late(time) = time.hour > 22 || time == ()\nprintln(late(#{ \"hour\": 3 }))\n"
            )
            .is_empty()
        );
        assert_eq!(
            reached(
                "fn f() = {\n    let time = time.now_ms()\n    time\n}\nprintln([f(), \"\"])\n"
            ),
            ["time"]
        );
    }

    #[test]
    fn code_made_at_run_time_can_do_anything() {
        for source in [
            "println(meta.eval(\"1\"))\n",
            "let m = runtime\nprintln(m.version())\n",
        ] {
            let p = profile_of(&[("main.ol", source)]);
            assert_eq!(names(&p).len(), Capability::ALL.len(), "{source}");
            assert_eq!(p.any.len(), 1);
            assert!(p.whole_engine);
        }
    }

    /// What leave_out.rs goes by: a module missed here is cut from under
    /// the program.
    #[test]
    fn every_module_at_hand_is_reached() {
        let profile = profile_of(&[(
            "main.ol",
            "use fs { read_file as slurp }\nuse crypto\nlet c = compress\nlet g = random.rng(1)\n\
             fn unused() = pg.connect(\"\")\nprintln([slurp, crypto.sha256, c.gzip, \"a\"])\n\
             println(ods.frame(#{ \"a\": [1.0, 2.0] }).describe())\n",
        )]);
        for module in ["fs", "crypto", "compress", "random", "ods"] {
            assert!(profile.reaches_module(module), "{module}");
        }
        for module in ["pg", "http", "db", "sim", "learn"] {
            assert!(!profile.reaches_module(module), "{module}");
        }
        let any = profile_of(&[("main.ol", "println([meta.eval(\"1\"), \"a\"])\n")]);
        assert!(any.reaches_module("http"));
    }

    #[test]
    fn the_lean_runtime_is_for_programs_that_cannot_reach_what_it_lacks() {
        let whole = |source: &str| profile_of(&[("main.ol", source)]).whole_engine;
        assert!(!whole(
            "// a gui would be nice\nprintln([\"gui\", 1])\nfn unused() = gui.open(#{})\n"
        ));
        assert!(whole("let g = gui\nprintln([1, \"a\"])\n"));
        assert!(whole("println(runtime.features())\n"));
        assert!(whole("println(attempt(() => toad.gpu()))\n"));
        assert!(whole("use gui { open }\nprintln([1, \"a\"])\n"));
        assert!(whole("use std.gui { open as show }\nprintln([1, \"a\"])\n"));
        assert!(whole(
            "fn f() = {\n    use toad { * }\n    gpu()\n}\nprintln([f(), \"a\"])\n"
        ));
        // the namespace alone reaches nothing until it is used
        assert!(!whole("use gui\nprintln([1, \"a\"])\n"));
        assert!(!whole(
            "use re { is_match }\nprintln([is_match(\"a\", \"a\"), \"a\"])\n"
        ));
    }
}
