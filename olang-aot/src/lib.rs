//! olang's ahead-of-time compiler.

// The code writers pass a call's parts one by one.
#![allow(clippy::too_many_arguments)]
//!
//! It is a crate of its own, apart from the engine: olang hands `olang build
//! --native` and `olang check --native` to its binary (`olang::native_build`),
//! so an olang without it stays small. What it needs from the engine is
//! public there.
//!
//! The pipeline: olang's own parser builds the syntax tree; `lower`
//! resolves names and refuses what it does not compile yet; `infer` gives
//! every value a static kind, specializing each function to the argument
//! kinds it is called with; `cgen` writes one C translation unit, runtime
//! included; the system C compiler makes the native binary.
//!
//! Why C and not Cranelift or LLVM directly: the binary needs a linker,
//! so a C toolchain is needed either way, and on macOS that toolchain is
//! clang, which is LLVM. Writing C gets LLVM's whole optimizer (inlining,
//! vectorizing, the register allocator C compilers use) with no LLVM
//! dependency in olang's build and nothing to keep in step with LLVM's
//! releases. Cranelift's object backend stays the option for a quick debug
//! build later; its code is the JIT's, which is what this is measured
//! against.

mod allocator;
pub mod boxed;
pub mod capabilities;
pub mod cgen;
pub mod debug;
mod digest;
pub mod explain;
pub mod infer;
pub mod ir;
pub mod island;
mod leave_out;
mod link;
pub mod lower;
pub mod modules;
mod parallel;
mod profile;
pub mod report;
pub mod split;
mod times;
mod walk;

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use olang::native_build::c_compiler::CCompiler;

/// Why a program was not compiled: the line (0 when none applies) and
/// the reason.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub line: u32,
    pub message: String,
}

impl CompileError {
    /// At a line, or at a statement's place (`report::place`).
    pub fn at(line: u32, message: impl Into<String>) -> Self {
        CompileError {
            line: report::line_of(line),
            message: message.into(),
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: {}", self.line, self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for CompileError {}

/// The C translation unit for an olang program, as a reader wants it.
pub fn compile_to_c(source: &str, file: &str) -> Result<String, CompileError> {
    typed_c(source, file, None)
}

/// The C translation unit for an olang program. With `lines`, the source
/// file's whole path, it has olang's lines and names (debug.rs).
fn typed_c(source: &str, file: &str, lines: Option<&Path>) -> Result<String, CompileError> {
    typed_c_files(source, file, lines).map(|(c, _)| c)
}

/// `typed_c`, and the files the program is made of, the entry first.
fn typed_c_files(
    source: &str,
    file: &str,
    lines: Option<&Path>,
) -> Result<(String, Vec<PathBuf>), CompileError> {
    let (mods, ir, typed) = typed_program(source, file)?;
    let tables = report::source_tables_of(&mods);
    let generated = debug::not_olang(lines.is_some());
    let c = generated + &tables + &cgen::emit(&ir, &typed, file, lines);
    Ok((c, mods.mods.into_iter().map(|m| m.path).collect()))
}

/// A program the typed back end takes: its files, its lowered form and
/// the kinds of everything in it.
fn typed_program(
    source: &str,
    file: &str,
) -> Result<(modules::Modules, ir::Program, infer::Typed), CompileError> {
    let parser = olang::parser::Parser::new();
    let program = parser
        .parse(source)
        .map_err(|e| CompileError::at(0, format!("parse error: {e}")))?;
    let mods = modules::load(file, source, program)?;
    let files: Vec<lower::File> = mods
        .mods
        .iter()
        .map(|m| lower::File {
            program: &m.program,
            base: m.base,
        })
        .collect();
    let lowered = || -> Result<(ir::Program, infer::Typed), CompileError> {
        let mut ir = lower::lower_files(&files, &mods.uses)?;
        if mods.mods.len() > 1 {
            ir.files = mods
                .mods
                .iter()
                .map(|m| ir::SourceFile {
                    display: m.display.clone(),
                    path: m.path.clone(),
                    base: m.base,
                })
                .collect();
        }
        // Lists of 0s and 1s as bytes where the C generator handles every
        // use of them; otherwise as any list of Ints.
        let typed = if cgen::may_make_bits(&ir) {
            match infer::infer_bits(&ir) {
                Ok(t) if cgen::bits_supported(&ir, &t) => t,
                _ => infer::infer(&ir)?,
            }
        } else {
            infer::infer(&ir)?
        };
        Ok((ir, typed))
    };
    let (ir, typed) = lowered().map_err(|e| mods.in_file(e))?;
    drop(files);
    Ok((mods, ir, typed))
}

/// Whether `file` compiles to machine code, and how each of its functions
/// does (explain.rs). `jobs` threads make the C, which is where the boxed
/// back end finds what it refuses.
pub fn check(file: &Path, source: &str, jobs: usize) -> Result<explain::Report, CompileError> {
    let program = file.display().to_string();
    let scope_error = olang::parser::Parser::new()
        .parse(source)
        .ok()
        .and_then(|p| boxed::scope_error(&p.statements));
    let typed = match scope_error {
        Some(e) => Err(CompileError::at(e.line, e.message)),
        None => typed_program(source, &program),
    };
    let refusal = match typed {
        Ok((mods, ir, typed)) => {
            let files = mods
                .mods
                .iter()
                .enumerate()
                .map(|(m, module)| {
                    let functions = explain::of_typed(&ir, &typed, m, module.base);
                    let path = if m == 0 {
                        std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
                    } else {
                        module.path.clone()
                    };
                    let shown = if m == 0 {
                        file.file_name().map_or_else(
                            || program.clone(),
                            |name| name.to_string_lossy().into_owned(),
                        )
                    } else {
                        module.display.clone()
                    };
                    explain::File {
                        path,
                        shown,
                        boxed_because: None,
                        functions,
                    }
                })
                .collect();
            return Ok(explain::Report {
                program,
                typed: true,
                files,
            });
        }
        Err(refusal) => refusal,
    };
    let keep_in = shared_cache_dir();
    let compiled = boxed::compile_with(
        file,
        source,
        jobs,
        true,
        keep_in.as_deref(),
        Some(&refusal),
        || {},
    )?;
    Ok(explain::Report {
        program,
        typed: false,
        files: compiled.explained,
    })
}

/// What a program compiled to.
pub struct Output {
    /// The whole program, or with `units` the declarations they draw on.
    pub c: String,
    /// A large boxed program's translation units (see `split.rs`); empty
    /// when `c` is the whole program.
    pub units: Vec<String>,
    /// Further translation units (a boxed program's typed islands).
    pub extra_c: Vec<String>,
    /// Boxed code: the binary links the runtime library
    /// (`olang-aot-runtime`). `typed_refusal` says why the typed back end
    /// did not take it.
    pub boxed: bool,
    pub typed_refusal: Option<CompileError>,
    /// The source files compiled, the entry first (a boxed program's
    /// modules in load order; embedded ones as `__embedded__/NAME`).
    pub files: Vec<PathBuf>,
    /// What the program can reach: files, the network, the clock.
    pub capabilities: capabilities::Profile,
}

/// Compile a program: the typed back end when it takes the whole
/// program, else the boxed one (which follows its `use`s).
pub fn compile(file: &Path, source: &str) -> Result<Output, CompileError> {
    compile_units(file, source, 1, false)
}

/// `compile`, with a boxed program split into about `units` translation
/// units when it is large enough to gain from that, and with `lines` with
/// olang's lines and names in its C (debug.rs).
pub fn compile_units(
    file: &Path,
    source: &str,
    units: usize,
    lines: bool,
) -> Result<Output, CompileError> {
    compile_with(file, source, units, lines, None, || {})
}

/// `compile_units`, with each module's C kept in the folder `keep_in`
/// (boxed/kept.rs), and `boxed_loaded` called once the program is known to
/// be a boxed one whose files all parse, while its C is still to be made.
fn compile_with(
    file: &Path,
    source: &str,
    units: usize,
    lines: bool,
    keep_in: Option<&Path>,
    boxed_loaded: impl FnOnce(),
) -> Result<Output, CompileError> {
    let path = lines.then(|| debug::source_path(file));
    let typed_c = || typed_c_files(source, &file.display().to_string(), path.as_deref());
    // a program `olang run` refuses before running (a write to a binding
    // that is not `mut`) is the boxed back end's: it raises that error
    let trying_typed = times::phase("typed back end");
    let typed = match olang::parser::Parser::new().parse(source) {
        Ok(p) => match boxed::scope_error(&p.statements) {
            Some(e) => Err(CompileError::at(e.line, e.message)),
            None => typed_c(),
        },
        Err(_) => typed_c(),
    };
    drop(trying_typed);
    match typed {
        Ok((c, files)) => Ok(Output {
            c,
            units: Vec::new(),
            extra_c: Vec::new(),
            boxed: false,
            typed_refusal: None,
            // the entry as it was named, then the files it imports
            files: std::iter::once(file.to_path_buf())
                .chain(files.into_iter().skip(1))
                .collect(),
            capabilities: boxed::capabilities(file, source)?,
        }),
        Err(typed) => {
            let b = boxed::compile_with(file, source, units, lines, keep_in, None, boxed_loaded)?;
            Ok(Output {
                c: b.c,
                units: b.units,
                extra_c: b.islands,
                boxed: true,
                typed_refusal: Some(typed),
                files: b.files,
                capabilities: b.capabilities,
            })
        }
    }
}

/// Whether binaries link only what their program can reach.
/// `OLANG_AOT_LEAN=0` links the whole engine, to tell whether a fault
/// comes from what was left out.
fn lean_binaries() -> bool {
    std::env::var_os("OLANG_AOT_LEAN").is_none_or(|v| v != "0")
}

/// The flags that leave out what the program cannot reach (leave_out.rs).
fn leave_out_args(profile: &capabilities::Profile, runtime: &Path) -> Vec<String> {
    if lean_binaries() {
        leave_out::link_args(profile, runtime)
    } else {
        Vec::new()
    }
}

/// Where the runtime library is: `$OLANG_AOT_RUNTIME`, else beside this
/// executable (cargo puts both in the same target folder). With `lean`,
/// the lean runtime (`libolang_aot_runtime_lean.a`, olang without `gui`
/// and `toad`) when there is one beside it, else the whole one.
/// `OLANG_AOT_LEAN=0` always links the whole one.
fn runtime_lib(lean: bool) -> Result<PathBuf, String> {
    let whole = whole_runtime_lib()?;
    if lean && lean_binaries() {
        let beside = whole.with_file_name("libolang_aot_runtime_lean.a");
        if beside.is_file() {
            return Ok(beside);
        }
    }
    Ok(whole)
}

/// Where `build` writes a program's capability profile: beside the binary.
pub fn capabilities_path(out: &Path) -> PathBuf {
    let mut p = out.as_os_str().to_owned();
    p.push(".capabilities.json");
    PathBuf::from(p)
}

/// The linker flag that drops code and data nothing reaches: most of the
/// runtime library in a small program.
fn dead_code_link_arg() -> &'static str {
    if cfg!(target_os = "macos") {
        "-Wl,-dead_strip"
    } else {
        "-Wl,--gc-sections"
    }
}

/// Whether a build can find the runtime library it links: `cargo test`
/// does not build it, so tests that build a binary skip without it
/// (tools/gate.sh builds it and names it).
pub fn has_runtime_library() -> bool {
    whole_runtime_lib().is_ok()
}

/// The whole runtime library: `$OLANG_AOT_RUNTIME`, else beside this
/// executable.
fn whole_runtime_lib() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("OLANG_AOT_RUNTIME") {
        return Ok(PathBuf::from(p));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut dirs = Vec::new();
    if let Some(d) = exe.parent() {
        dirs.push(d.to_path_buf());
        if let Some(up) = d.parent() {
            dirs.push(up.to_path_buf());
        }
    }
    for d in &dirs {
        let p = d.join("libolang_aot_runtime.a");
        if p.exists() {
            return Ok(p);
        }
    }
    Err("the runtime library libolang_aot_runtime.a was not found beside olang-aot; build it with `cargo build -p olang-aot-runtime --release` or set OLANG_AOT_RUNTIME".into())
}

/// The system libraries the runtime library needs (rustc's
/// `native-static-libs` for it): `$OLANG_AOT_LINK`, else the `.link` file
/// beside a released runtime, whose features are not always a checkout's,
/// else what a checkout's build needs.
fn runtime_link_args(runtime: &Path) -> Vec<String> {
    if let Ok(s) = std::env::var("OLANG_AOT_LINK") {
        return s.split_whitespace().map(String::from).collect();
    }
    if let Ok(s) = std::fs::read_to_string(runtime.with_extension("link")) {
        return weak_core_audio(&s);
    }
    let s = if cfg!(target_os = "macos") {
        include_str!("rt/link_macos.txt")
    } else {
        include_str!("rt/link_linux.txt")
    };
    weak_core_audio(s)
}

/// The words of `libraries`, with CoreAudio linked weakly: the runtime
/// names two of its functions that only macOS 14.2 and later have, and
/// never calls them (olang's build.rs says more).
fn weak_core_audio(libraries: &str) -> Vec<String> {
    let mut words: Vec<String> = libraries.split_whitespace().map(String::from).collect();
    for at in 1..words.len() {
        if words[at] == "CoreAudio" && words[at - 1] == "-framework" {
            words[at - 1] = "-weak_framework".into();
        }
    }
    words
}

/// The project folder holding `file`: the nearest olang.toml above it.
fn project_root(file: &Path) -> Option<PathBuf> {
    let file = std::fs::canonicalize(file).ok()?;
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join("olang.toml").is_file() {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

/// A project that lists Rust `[extensions]` runs, under `olang run`, in
/// its own olang with them installed. Its native binary links a runtime
/// built the same way: cargo builds it in the project's `.olang` folder,
/// beside (and sharing the build of) `olang ext build`'s.
fn project_runtime(file: &Path) -> ProjectRuntime {
    let _phase = times::phase("project runtime (cargo)");
    let Some(root) = project_root(file) else {
        return Ok(None);
    };
    let exts = olang::ext_build::extensions(&root)?;
    if exts.is_empty() {
        return Ok(None);
    }
    let source = olang::ext_build::source();
    let olang::ext_build::Source::Tree(tree) = &source else {
        return Err("a project with [extensions] needs olang's source tree to build its runtime (set OLANG_SOURCE)".into());
    };
    let (cargo, _) = olang::ext_build::project_files(&exts, &source, &Default::default());
    let runtime_dep = format!(
        "olang-aot-runtime = {{ path = {} }}\n",
        toml_string(&tree.join("olang-aot/runtime"))
    );
    let cargo = cargo
        .replace("name = \"olang-project\"", "name = \"olang-aot-project\"")
        .replace(
            "[[bin]]\nname = \"olang\"\npath = \"main.rs\"",
            "[lib]\npath = \"lib.rs\"\ncrate-type = [\"staticlib\"]",
        )
        .replace(
            "[dependencies]\n",
            &format!("[dependencies]\n{runtime_dep}"),
        );
    let installs: Vec<String> = exts
        .iter()
        .map(|e| format!("        {}::module(),", e.ident()))
        .collect();
    let lib = format!(
        "// Written by olang-aot: the runtime of this project's native\n\
         // binaries, with its Rust extensions installed before it runs.\n\
         pub use olang_aot_runtime;\n\n\
         #[unsafe(no_mangle)]\n\
         pub extern \"C\" fn olr_install_extensions() {{\n    \
             let modules = vec![\n{}\n    ];\n    \
             if let Err(e) = olang::ext::install(modules) {{\n        \
                 eprintln!(\"olang: {{e}}\");\n        \
                 std::process::exit(2);\n    \
             }}\n\
         }}\n",
        installs.join("\n")
    );
    let olang_dir = root.join(olang::ext_build::DIR);
    let dir = olang_dir.join("aot");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let ignore = olang_dir.join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(
            &ignore,
            "# a project's own olang: built, never committed\n*\n",
        );
    }
    write_if_changed(&dir.join("Cargo.toml"), &(cargo + SIZE_PROFILE))?;
    write_if_changed(&dir.join("lib.rs"), &lib)?;
    let target = project_target(&root);
    let profile = project_profile()?;
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.arg("build")
        .arg("--profile")
        .arg(profile)
        .arg("--manifest-path")
        .arg(dir.join("Cargo.toml"))
        // its errors still go to stderr as text
        .arg("--message-format=json-render-diagnostics")
        .stderr(std::process::Stdio::inherit())
        .env("CARGO_TARGET_DIR", &target);
    if cfg!(target_os = "macos") {
        cmd.env("MACOSX_DEPLOYMENT_TARGET", macos_minimum());
    }
    // olang's build script embeds the browser runtimes from the source
    // tree's target folder. When they are not there it watches files that
    // do not exist, and cargo then rebuilds olang on every build (15 to
    // 35 s for a large application). An empty stand-in embeds the same nothing and lets
    // cargo see the build as fresh.
    for (var, built) in [
        (
            "OLANG_WASM",
            "target/wasm32-unknown-unknown/release/olang_playground.wasm",
        ),
        ("OLANG_WASM_FULL", "target/wasm-full/olang.wasm"),
    ] {
        if std::env::var_os(var).is_some() {
            continue;
        }
        let wasm = tree.join(built);
        let wasm = if wasm.is_file() {
            wasm
        } else {
            let none = dir.join("no-browser-runtime.wasm");
            if !none.is_file() {
                std::fs::write(&none, b"").map_err(|e| format!("{}: {e}", none.display()))?;
            }
            none
        };
        cmd.env(var, wasm);
    }
    let built = cmd.output().map_err(|e| {
        format!("building this project's runtime runs cargo, and it could not be started ({e})")
    })?;
    if !built.status.success() {
        return Err("cargo could not build this project's runtime (its errors are above)".into());
    }
    let whole = whole_archives(&String::from_utf8_lossy(&built.stdout))?;
    Ok(Some(ProjectArchives {
        runtime: project_archive(&root, profile),
        whole,
    }))
}

/// The cargo profile a project's runtime is built with:
/// `$OLANG_AOT_PROJECT_PROFILE`, `quick` (`olang ext build`'s, the default)
/// or `size`, for a release.
fn project_profile() -> Result<&'static str, String> {
    match std::env::var("OLANG_AOT_PROJECT_PROFILE").as_deref() {
        Err(_) | Ok("" | "quick") => Ok("quick"),
        Ok("size") => Ok("size"),
        Ok(other) => Err(format!(
            "OLANG_AOT_PROJECT_PROFILE is quick or size, not `{other}`"
        )),
    }
}

/// The profile `size`: optimized over all crates at once, and compiled for
/// size but for olang and its data library, which do the program's own
/// work. Too slow to build for every day.
const SIZE_PROFILE: &str = r#"
[profile.size]
inherits = "release"
lto = "thin"
codegen-units = 1
debug = false

[profile.size.package."*"]
opt-level = "s"

[profile.size.package.olang]
opt-level = 3

[profile.size.package.olang-ods]
opt-level = 3

[profile.size.package.olang-aot-runtime]
opt-level = 3

[profile.size.package.libduckdb-sys]
opt-level = 3
"#;

/// Where cargo builds a project's own olang and its runtime.
fn project_target(root: &Path) -> PathBuf {
    root.join(olang::ext_build::DIR).join("ext").join("target")
}

/// A project's runtime, once it is built.
fn project_archive(root: &Path, profile: &str) -> PathBuf {
    project_target(root)
        .join(profile)
        .join("libolang_aot_project.a")
}

/// The archives that native extensions asked to be linked whole, from
/// cargo's messages. A C++ library that registers its parts from a static
/// constructor needs this, because nothing refers to the object that does
/// it (DuckDB's `sum` and its other functions). rustc links the archive
/// whole into a program of its own, but the request is lost in a static
/// library: the object is in the runtime's archive, and the linker leaves
/// it there.
fn whole_archives(messages: &str) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for message in messages
        .lines()
        .filter(|line| line.contains("+whole-archive"))
    {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(message) else {
            continue;
        };
        if message["reason"] != "build-script-executed" {
            continue;
        }
        let strings = |key: &str| {
            message[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
        };
        // `static:+whole-archive,-bundle=name`
        for library in strings("linked_libs") {
            let Some((kind, name)) = library.split_once('=') else {
                continue;
            };
            let Some(("static", modifiers)) = kind.split_once(':') else {
                continue;
            };
            let has = |modifier: &str| modifiers.split(',').any(|m| m == modifier);
            if !has("+whole-archive") {
                continue;
            }
            let file = if has("+verbatim") {
                name.to_string()
            } else {
                format!("lib{name}.a")
            };
            let archive = strings("linked_paths")
                .map(|path| {
                    Path::new(path.split_once('=').map_or(path, |(_, folder)| folder)).join(&file)
                })
                .find(|path| path.is_file())
                .ok_or_else(|| {
                    format!(
                        "an extension links {file} whole, and it is not where its build script says"
                    )
                })?;
            if !found.contains(&archive) {
                found.push(archive);
            }
        }
    }
    Ok(found)
}

/// The arguments that link every object of `archive`, referred to or not.
fn linked_whole(archive: &Path) -> Vec<OsString> {
    if cfg!(target_os = "macos") {
        vec![
            "-Xlinker".into(),
            "-force_load".into(),
            "-Xlinker".into(),
            archive.into(),
        ]
    } else {
        vec![
            "-Wl,--whole-archive".into(),
            archive.into(),
            "-Wl,--no-whole-archive".into(),
        ]
    }
}

/// A project's own runtime, and the archives its extensions need whole.
struct ProjectArchives {
    runtime: PathBuf,
    whole: Vec<PathBuf>,
}

/// What `project_runtime` answers.
type ProjectRuntime = Result<Option<ProjectArchives>, String>;

fn toml_string(p: &Path) -> String {
    format!(
        "\"{}\"",
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).is_ok_and(|t| t == text) {
        return Ok(());
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub struct BuildOptions {
    /// The C compiler: `$CC`, else `cc`.
    pub cc: Option<String>,
    /// Keep the generated C beside the binary (`<out>.c`).
    pub keep_c: bool,
    /// Optimization level passed to the C compiler.
    pub opt: String,
    /// Tune for the machine building it (`-march=native`): faster, but
    /// the binary may not run on an older CPU.
    pub native_cpu: bool,
    /// C compilers to run at once, and so the units a large program is
    /// split into; None for the machine's cores.
    pub jobs: Option<usize>,
    /// Leave the binary's symbols and debug information in it rather than
    /// in a file beside it.
    pub keep_symbols: bool,
    /// Debug information in olang's terms: its files, lines and names.
    pub debug_info: bool,
    /// All that the program may reach; None for anything.
    pub allowed: Option<Vec<capabilities::Capability>>,
    /// Sample the program while it runs and write its profile when it ends
    /// (profile.rs).
    pub profile: bool,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            cc: None,
            keep_c: false,
            opt: "-O2".into(),
            native_cpu: false,
            jobs: None,
            keep_symbols: false,
            debug_info: true,
            allowed: None,
            profile: false,
        }
    }
}

/// The C compiler folds a libm call on a constant with its own correctly
/// rounded arithmetic, which can differ in the last bit from the libm
/// that `olang run` calls at run time (`math.cos(-39.8)`). These are
/// always called.
const NO_FOLD_LIBM: &[&str] = &[
    "-fno-builtin-sin",
    "-fno-builtin-cos",
    "-fno-builtin-tan",
    "-fno-builtin-exp",
    "-fno-builtin-log",
    "-fno-builtin-pow",
];

/// Compile `file` to a native executable at `out`, with its capability
/// profile beside it (`capabilities_path`).
pub fn build(
    file: &Path,
    out: &Path,
    opts: &BuildOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(why) = opts
        .profile
        .then(|| profile::refusal(opts.debug_info))
        .flatten()
    {
        return Err(why.into());
    }
    let source = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let _whole = times::phase("whole build");
    let cc = c_compiler(opts)?;
    let jobs = opts.jobs.unwrap_or_else(split::default_jobs).max(1);
    // Cargo looks over a project's runtime while the C is made. Only when
    // it was built before: the first build takes minutes, which a program
    // that does not compile should not cost.
    let project_file = file.to_path_buf();
    let mut looking_over = None;
    let compiled = compile_with(
        file,
        &source,
        jobs,
        opts.debug_info,
        shared_cache_dir().as_deref(),
        || {
            if project_root(&project_file).is_some_and(|root| {
                project_profile().is_ok_and(|profile| project_archive(&root, profile).is_file())
            }) {
                looking_over = Some(std::thread::spawn(move || project_runtime(&project_file)));
            }
        },
    );
    let looked_over = looking_over.map(|cargo| {
        cargo
            .join()
            .unwrap_or_else(|_| Err("building this project's runtime stopped".into()))
    });
    let compiled = compiled.map_err(|e| format!("{}: {e}", file.display()))?;
    let project = || looked_over.unwrap_or_else(|| project_runtime(file));
    // on every build, so it is never an older program's
    let profile_path = capabilities_path(out);
    std::fs::write(
        &profile_path,
        compiled.capabilities.to_json(&file.display().to_string()),
    )
    .map_err(|e| format!("{}: {e}", profile_path.display()))?;
    if let Some(refused) = opts
        .allowed
        .as_ref()
        .and_then(|allowed| compiled.capabilities.beyond(allowed))
    {
        return Err(refused.into());
    }
    if !compiled.units.is_empty() {
        let built = build_units(project, file, out, opts, &cc.name, jobs, compiled);
        return built.map_err(|why| toolchain_fault(&cc, why));
    }
    // the C: kept beside the output with `--emit-c`, else with the objects
    // in a folder of this build's own, removed after it
    let dir = build_dir(out);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let c_path = if opts.keep_c {
        let mut p = out.as_os_str().to_owned();
        p.push(".c");
        PathBuf::from(p)
    } else {
        dir.join("program.c")
    };
    let built = build_whole(project, file, out, opts, &cc.name, compiled, &c_path, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    built.map_err(|why| toolchain_fault(&cc, why))
}

/// Why a build failed: what the C compiler lacks, when it can no longer
/// build a small program, else `why`.
fn toolchain_fault(cc: &CCompiler, why: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    cc.probe().map_or_else(Into::into, |()| why)
}

/// A folder for one build's own files.
fn build_dir(out: &Path) -> PathBuf {
    std::env::temp_dir().join(format!(
        "olang-aot-{}-{:x}",
        std::process::id(),
        fnv64(out.to_string_lossy().as_bytes())
    ))
}

/// The C compiler: `BuildOptions::cc`, else `$CC`, else `cc`, once it has
/// built a small program. One that did is noted in the build cache, so the
/// next build does not try it again while it is the same file.
fn c_compiler(opts: &BuildOptions) -> Result<CCompiler, String> {
    let cc = olang::native_build::c_compiler::find(opts.cc.as_deref())?;
    let note = shared_cache_dir().map(|dir| dir.join("c-compiler"));
    let works = format!(
        "{:?}\n{:?}\n{:?}\n",
        cc.path,
        link::read_identity(&cc.path),
        std::env::var_os("PATH")
    );
    if note
        .as_ref()
        .and_then(|note| std::fs::read_to_string(note).ok())
        .is_some_and(|noted| noted == works)
    {
        return Ok(cc);
    }
    cc.probe()?;
    if let Some(note) = note {
        let _ = std::fs::write(note, works);
    }
    Ok(cc)
}

/// The oldest macOS a program built here starts on: olang's own, and that
/// of the runtime it is linked with. The C compiler's default is the macOS
/// of the Mac it runs on, so a program did not start on an older one.
const OLDEST_MACOS: &str = "11.0";

/// `$MACOSX_DEPLOYMENT_TARGET`, which Apple's tools and cargo read, else
/// [`OLDEST_MACOS`].
fn macos_minimum() -> String {
    std::env::var("MACOSX_DEPLOYMENT_TARGET")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| OLDEST_MACOS.into())
}

/// [`macos_minimum`] as the C compiler's flag, for compiling and linking;
/// nothing elsewhere.
fn macos_minimum_flag() -> Option<String> {
    cfg!(target_os = "macos").then(|| format!("-mmacosx-version-min={}", macos_minimum()))
}

/// The flags every C file is compiled with.
fn c_flags(opts: &BuildOptions, extensions: bool) -> Vec<String> {
    // olang never fuses a multiply and an add; neither may the C compiler,
    // so results agree with `olang run` to the bit. The runtime checks
    // every domain itself; errno is never read.
    let mut flags: Vec<String> = [
        &opts.opt,
        "-ffp-contract=off",
        "-fno-math-errno",
        "-fwrapv",
        "-w",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(NO_FOLD_LIBM.iter().map(|s| s.to_string()))
    .collect();
    flags.extend(macos_minimum_flag());
    if opts.debug_info {
        flags.extend(debug::C_FLAGS.iter().map(|s| s.to_string()));
    }
    if extensions {
        flags.push("-DOL_EXTENSIONS".into());
    }
    if opts.native_cpu {
        flags.push("-march=native".into());
    }
    if opts.profile {
        flags.push(profile::C_FLAG.into());
    }
    flags
}

/// The C file at `c_path` compiled to `object`. The compiler reads it from
/// its standard input, so the object names no temporary file and the same
/// C always makes the same object.
fn compile_object(cc: &str, flags: &[String], c_path: &Path, object: &Path) -> Result<(), String> {
    let c = std::fs::File::open(c_path).map_err(|e| format!("{}: {e}", c_path.display()))?;
    let done = Command::new(cc)
        .args(flags)
        .args(["-c", "-x", "c", "-o"])
        .arg(object)
        .arg("-")
        .stdin(c)
        .output()
        .map_err(|e| format!("could not run the C compiler `{cc}`: {e}"))?;
    let said = String::from_utf8_lossy(&done.stderr);
    if !done.status.success() {
        return Err(format!(
            "the C compiler `{cc}` failed on {} ({})\n{said}",
            c_path.display(),
            done.status
        ));
    }
    eprint!("{said}");
    Ok(())
}

/// Build a program whose C is one unit, and its islands.
fn build_whole(
    project: impl FnOnce() -> ProjectRuntime,
    file: &Path,
    out: &Path,
    opts: &BuildOptions,
    cc: &str,
    compiled: Output,
    c_path: &Path,
    dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::write(c_path, &compiled.c)?;
    let mut sources = vec![c_path.to_path_buf()];
    for (k, extra) in compiled.extra_c.iter().enumerate() {
        let mut p = c_path.as_os_str().to_owned();
        p.push(format!(".island{k}.c"));
        let p = PathBuf::from(p);
        std::fs::write(&p, extra)?;
        sources.push(p);
    }
    let project = if compiled.boxed { project()? } else { None };
    let flags = c_flags(opts, project.is_some());
    // compiled, then linked: the objects are there until the debug
    // information is split off (link.rs)
    let mut objects = Vec::new();
    for (k, source) in sources.iter().enumerate() {
        let object = dir.join(format!("{k}.o"));
        compile_object(cc, &flags, source, &object)?;
        objects.push(object);
    }
    let mut args: Vec<OsString> = objects.into_iter().map(OsString::from).collect();
    let profile = opts.profile.then(|| profile::Program {
        file: file.display().to_string(),
        boxed: compiled.boxed,
    });
    if opts.profile {
        let source = dir.join("profile.c");
        std::fs::write(&source, profile::SAMPLER)
            .map_err(|e| format!("{}: {e}", source.display()))?;
        let object = dir.join("profile.o");
        compile_object(cc, &profile::sampler_flags(&flags), &source, &object)?;
        args.push(object.into());
        args.extend(profile::link_args().map(OsString::from));
    }
    let profile = profile.as_ref();
    if !compiled.boxed {
        // a small program on its own: no linker is slow with it
        args.push("-lm".into());
        let keep_symbols = opts.keep_symbols || !opts.debug_info;
        return Ok(link::Link {
            cc,
            args,
            keep_symbols,
            cache: None,
            compiler: "",
            own_linker: true,
            profile,
        }
        .run(out)?);
    }
    let (runtime, extensions) = match project {
        Some(project) => (project.runtime, Some(project.whole)),
        None => (runtime_lib(!compiled.capabilities.whole_engine)?, None),
    };
    if let Some(definitions) = allocator::definitions(&runtime) {
        let source = dir.join("jemalloc.c");
        std::fs::write(&source, definitions).map_err(|e| format!("{}: {e}", source.display()))?;
        let object = dir.join("jemalloc.o");
        compile_object(cc, &allocator::flags(&flags), &source, &object)?;
        args.push(object.into());
    }
    args.extend(runtime_args(
        &compiled.capabilities,
        &runtime,
        extensions.as_deref(),
    ));
    Ok(link::Link {
        cc,
        args,
        keep_symbols: opts.keep_symbols,
        cache: None,
        compiler: "",
        own_linker: false,
        profile,
    }
    .run(out)?)
}

/// What links the runtime into a boxed program, after its objects.
/// `extensions` is there for a project that has them: the archives they
/// need whole.
fn runtime_args(
    capabilities: &capabilities::Profile,
    runtime: &Path,
    extensions: Option<&[PathBuf]>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    if let Some(whole) = extensions {
        // extensions may carry C++ (DuckDB): its standard library
        args.push(
            if cfg!(target_os = "macos") {
                "-lc++"
            } else {
                "-lstdc++"
            }
            .into(),
        );
        args.extend(whole.iter().flat_map(|archive| linked_whole(archive)));
    }
    args.extend(allocator::link_args());
    args.extend(
        leave_out_args(capabilities, runtime)
            .into_iter()
            .map(OsString::from),
    );
    args.push(runtime.into());
    args.extend(runtime_link_args(runtime).into_iter().map(OsString::from));
    args.push("-lm".into());
    args.push(dead_code_link_arg().into());
    args
}

/// Build a program split into units (`split.rs`): each unit compiled to
/// an object by its own C compiler, `jobs` at a time, then all linked.
/// Objects come from the build cache (`ObjectCache`) when a unit's C, the
/// compiler and its flags are ones it has seen, so a rebuild after an edit
/// compiles only the units the edit changed. With `--emit-c` the units'
/// C is kept in `<out>.aot`.
fn build_units(
    project: impl FnOnce() -> ProjectRuntime,
    file: &Path,
    out: &Path,
    opts: &BuildOptions,
    cc: &str,
    jobs: usize,
    compiled: Output,
) -> Result<(), Box<dyn std::error::Error>> {
    // the project's runtime first: whether it has extensions is a C flag
    let (runtime, extensions) = match project()? {
        Some(project) => (project.runtime, Some(project.whole)),
        None => (runtime_lib(!compiled.capabilities.whole_engine)?, None),
    };
    let flags = c_flags(opts, extensions.is_some());
    // the C files: kept beside the output with `--emit-c`, else in a
    // folder of this build's own, removed after it
    let c_dir = if opts.keep_c {
        let mut p = out.as_os_str().to_owned();
        p.push(".aot");
        PathBuf::from(p)
    } else {
        build_dir(out)
    };
    std::fs::create_dir_all(&c_dir).map_err(|e| format!("{}: {e}", c_dir.display()))?;
    if opts.keep_c {
        write_if_changed(&c_dir.join("ol.h"), &compiled.c)?;
    }
    let cache_lookup = times::phase("hash the C, look up objects");
    let cache = ObjectCache::open(&c_dir);
    // an object depends on the compiler (its version too), its flags and
    // its C, which holds every declaration it reads
    let version = compiler_version(cc);
    let compiler = |flags: &[String]| format!("{cc}\n{version}\n{}", flags.join(" "));
    let program_compiler = compiler(&flags);
    let sources = compiled
        .units
        .iter()
        .enumerate()
        .map(|(k, unit)| (format!("u{k}"), unit))
        .chain(
            compiled
                .extra_c
                .iter()
                .enumerate()
                .map(|(k, island)| (format!("island{k}"), island)),
        );
    let sources: Vec<(String, &String)> = sources.collect();
    let names = parallel::in_order(jobs, &sources, |(_, text)| {
        cache.object(&program_compiler, text)
    });
    let allocator_flags = allocator::flags(&flags);
    let allocator = allocator::definitions(&runtime).map(|text| {
        (
            "jemalloc".to_string(),
            text,
            cache.object(&compiler(&allocator_flags), text),
            &allocator_flags,
        )
    });
    let sampler_flags = profile::sampler_flags(&flags);
    let sampler = opts.profile.then(|| {
        (
            "profile".to_string(),
            profile::SAMPLER,
            cache.object(&compiler(&sampler_flags), profile::SAMPLER),
            &sampler_flags,
        )
    });
    let units = sources
        .into_iter()
        .zip(names)
        .map(|((name, text), object)| (name, text.as_str(), object, &flags));
    let mut todo = Vec::new();
    let mut objects = Vec::new();
    for (name, text, object, flags) in units.chain(allocator).chain(sampler) {
        if !cache.has(&object) {
            let c_path = c_dir.join(format!("{name}.c"));
            write_if_changed(&c_path, text)?;
            todo.push((c_path, object.clone(), flags));
        } else if opts.keep_c {
            write_if_changed(&c_dir.join(format!("{name}.c")), text)?;
        }
        objects.push(object);
    }
    drop(cache_lookup);
    let compiling = times::phase("compile the C");
    let todo = std::sync::Mutex::new(todo);
    let failed = std::sync::Mutex::new(Vec::<String>::new());
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| {
                loop {
                    let Some((c_path, object, flags)) = todo.lock().unwrap().pop() else {
                        break;
                    };
                    // written under a name of its own and moved in place
                    // whole, so another build never links half an object
                    let mut partial = object.as_os_str().to_owned();
                    partial.push(format!(".{}.part", std::process::id()));
                    let partial = PathBuf::from(partial);
                    let compiled = compile_object(cc, flags, &c_path, &partial).and_then(|()| {
                        std::fs::rename(&partial, &object)
                            .map_err(|e| format!("{}: {e}", object.display()))
                    });
                    if let Err(e) = compiled {
                        let _ = std::fs::remove_file(&partial);
                        failed.lock().unwrap().push(e);
                    }
                }
            });
        }
    });
    drop(compiling);
    let failed = failed.into_inner().unwrap();
    if !failed.is_empty() {
        return Err(failed.join("\n").into());
    }
    let mut args: Vec<OsString> = objects.iter().map(OsString::from).collect();
    args.extend(
        opts.profile
            .then(profile::link_args)
            .flatten()
            .map(OsString::from),
    );
    args.extend(runtime_args(
        &compiled.capabilities,
        &runtime,
        extensions.as_deref(),
    ));
    let profile = opts.profile.then(|| profile::Program {
        file: file.display().to_string(),
        boxed: true,
    });
    let linked = link::Link {
        cc,
        args,
        keep_symbols: opts.keep_symbols,
        cache: cache.shared.then_some(cache.dir.as_path()),
        compiler: &version,
        own_linker: false,
        profile: profile.as_ref(),
    }
    .run(out);
    if !opts.keep_c {
        let _ = std::fs::remove_dir_all(&c_dir);
    }
    cache.finish(&objects);
    Ok(linked?)
}

/// What `cc --version` says, so a new compiler misses the cache.
fn compiler_version(cc: &str) -> String {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The objects of split builds, by a hash of what made them (compiler,
/// flags, C), in the user's cache folder: `$OLANG_AOT_CACHE_DIR`, else
/// `~/Library/Caches/olang-aot` on macOS and `$XDG_CACHE_HOME/olang-aot`
/// or `~/.cache/olang-aot` elsewhere. Any program's build reuses any
/// object, whatever the output's path. `OLANG_AOT_CACHE=0` turns it off
/// (each build then compiles every unit, in a folder removed after), and
/// `OLANG_AOT_CACHE_MB` bounds its size (default 2048): past it, the
/// objects used longest ago go.
struct ObjectCache {
    dir: PathBuf,
    /// Without a cache, objects go in the build's own folder.
    shared: bool,
}

/// The cache's size bound when `OLANG_AOT_CACHE_MB` sets none.
const CACHE_MB: u64 = 2048;

/// An object used this recently is never pruned: a build running beside
/// this one may be about to link it.
const CACHE_KEEP_RECENT: std::time::Duration = std::time::Duration::from_secs(600);

impl ObjectCache {
    fn open(build_dir: &Path) -> ObjectCache {
        if let Some(dir) = shared_cache_dir() {
            return ObjectCache { dir, shared: true };
        }
        ObjectCache {
            dir: build_dir.to_path_buf(),
            shared: false,
        }
    }

    /// Where the object of `text` compiled by `compiler` is or goes.
    fn object(&self, compiler: &str, text: &str) -> PathBuf {
        let mut key = String::with_capacity(compiler.len() + text.len() + 1);
        key.push_str(compiler);
        key.push('\0');
        key.push_str(text);
        // two hashes, the second over the bytes backwards: 128 bits, so
        // two units never share a name
        let backwards = key
            .bytes()
            .rev()
            .fold(CACHE_SEED, |h, b| (h ^ b as u64).wrapping_mul(FNV_PRIME));
        let name = format!("{:016x}{backwards:016x}.o", fnv64(key.as_bytes()));
        self.dir.join(name)
    }

    fn has(&self, object: &Path) -> bool {
        if !self.shared || !object.is_file() {
            return false;
        }
        used_now(object);
        true
    }

    /// After a build: without a shared cache, its objects go; with one,
    /// the oldest objects go while it is over its bound.
    fn finish(&self, used: &[PathBuf]) {
        if !self.shared {
            for o in used {
                let _ = std::fs::remove_file(o);
            }
            return;
        }
        let bound = std::env::var("OLANG_AOT_CACHE_MB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(CACHE_MB)
            .saturating_mul(1 << 20);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut objects: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some((meta.modified().ok()?, meta.len(), e.path()))
            })
            .collect();
        let mut total: u64 = objects.iter().map(|o| o.1).sum();
        if total <= bound {
            return;
        }
        objects.sort();
        let now = std::time::SystemTime::now();
        // down to three quarters of the bound, so the next builds do not
        // prune again at once
        for (modified, len, path) in objects {
            if total <= bound / 4 * 3 {
                break;
            }
            if now
                .duration_since(modified)
                .is_ok_and(|age| age < CACHE_KEEP_RECENT)
            {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
    }
}

/// The cache folder, made if need be; None when the cache is off.
fn shared_cache_dir() -> Option<PathBuf> {
    let on = std::env::var("OLANG_AOT_CACHE").as_deref() != Ok("0");
    olang::native_build::cache().filter(|dir| on && std::fs::create_dir_all(dir).is_ok())
}

/// Mark a file of the cache as used now: the pruning keeps it longest.
pub(crate) fn used_now(file: &Path) {
    if let Ok(f) = std::fs::File::options().append(true).open(file) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// FNV-1a: a hash that stays the same from one build of olang-aot to the
/// next, for names and cache keys.
pub(crate) fn fnv64(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(FNV_OFFSET, |h, b| (h ^ *b as u64).wrapping_mul(FNV_PRIME))
}

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

/// Where the second hash of a cache key starts.
const CACHE_SEED: u64 = 0x6c62272e07bb0142;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod whole_archive_tests {
    use super::{linked_whole, whole_archives};
    use std::process::Command;

    /// A crate whose archive registers itself from a constructor that
    /// nothing refers to, as DuckDB does, built as a project's runtime is.
    const CRATE: [(&str, &str); 5] = [
        (
            "Cargo.toml",
            "[package]\nname = \"extension\"\nversion = \"0.0.0\"\nedition = \"2024\"\nbuild = \"build.rs\"\n\
             [lib]\npath = \"lib.rs\"\ncrate-type = [\"staticlib\"]\n\
             [profile.dev]\npanic = \"abort\"\n[workspace]\n",
        ),
        (
            "build.rs",
            r#"fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let run = |program: &str, arguments: &[&str]| assert!(std::process::Command::new(program).args(arguments).status().unwrap().success());
    run("cc", &["-c", "registers.c", "-o", &format!("{out}/registers.o")]);
    run("ar", &["rcs", &format!("{out}/libregisters.a"), &format!("{out}/registers.o")]);
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static:+whole-archive=registers");
}
"#,
        ),
        (
            "registers.c",
            "extern int registered;\n__attribute__((constructor)) static void add(void) { registered = 1; }\n",
        ),
        (
            "lib.rs",
            "#![no_std]\n#[unsafe(no_mangle)]\npub static mut registered: i32 = 0;\n\
             #[panic_handler]\nfn panic(_: &core::panic::PanicInfo) -> ! { loop {} }\n",
        ),
        (
            "main.c",
            "extern int registered;\nint main(void) { return registered; }\n",
        ),
    ];

    #[test]
    fn an_archive_an_extension_wants_whole_is_linked_whole() {
        let dir = std::env::temp_dir().join(format!("olang-aot-whole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in CRATE {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let built = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
            .args([
                "build",
                "--offline",
                "--message-format=json-render-diagnostics",
            ])
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let runtime = dir.join("target/debug/libextension.a");
        // what a program linked with these archives whole ends with
        let registered = |whole: &[std::path::PathBuf]| {
            let program = dir.join("program");
            let linked = Command::new("cc")
                .arg(dir.join("main.c"))
                .arg("-o")
                .arg(&program)
                .args(whole.iter().flat_map(|archive| linked_whole(archive)))
                .arg(&runtime)
                .output()
                .unwrap();
            assert!(
                linked.status.success(),
                "{}",
                String::from_utf8_lossy(&linked.stderr)
            );
            Command::new(&program).status().unwrap().code()
        };
        let whole = whole_archives(&String::from_utf8_lossy(&built.stdout)).unwrap();
        assert_eq!(whole.len(), 1);
        assert_eq!(registered(&whole), Some(1));
        // the linker leaves the object out when it is not asked for
        assert_eq!(registered(&[]), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_archives_wanted_whole_are_named_and_a_lost_one_is_an_error() {
        let message = |library: &str| {
            serde_json::json!({
                "reason": "build-script-executed",
                "linked_libs": [library],
                "linked_paths": ["native=/not/there"],
            })
            .to_string()
        };
        assert_eq!(whole_archives(&message("static=plain")), Ok(vec![]));
        assert_eq!(
            whole_archives(&message("static:-whole-archive=plain")),
            Ok(vec![])
        );
        assert!(
            whole_archives(&message("static:-bundle,+whole-archive=lost"))
                .is_err_and(|e| e.contains("liblost.a"))
        );
    }
}
