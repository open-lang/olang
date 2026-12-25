//! A project's own olang: `olang ext build`, and the hand-off to it.
//!
//! A project lists Rust extension crates in olang.toml:
//!
//! ```toml
//! [extensions]
//! image = "1.1"                                   # crates.io
//! fastmath = { git = "https://github.com/someone/fastmath", tag = "v1" }
//! local = { path = "rust/local" }
//! ```
//!
//! Each crate has `pub fn module() -> olang_ext::Module` at its root.
//!
//! An extension written in Zig is listed by its source:
//!
//! ```toml
//! strdist = { zig = "zig/strdist.zig" }           # or a folder with src/root.zig
//! ```
//!
//! For each, `olang ext build` writes a small crate under
//! `.olang/ext/zig/NAME/` whose build script compiles the Zig with
//! `olang_ext::zig::build` and whose `module()` reads it across the C ABI
//! (`olang_ext::c`); from there it is built in like any Rust crate.
//! `olang ext build` writes a small Cargo project under `.olang/ext/`
//! whose `main` installs every listed module and then runs olang's own
//! command line (`olang::cli::main`), builds it, and puts the binary at
//! `.olang/bin/olang` with a stamp of what it was built from. From then
//! on the olang on PATH, run inside the project, hands every command to
//! that binary; when olang.toml's `[extensions]` changed since, it says
//! to build again instead of running without them.
//!
//! olang itself comes from crates.io (`olangc`, at this olang's exact
//! version), or from a source tree: `OLANG_SOURCE`, or the tree this
//! olang was built from when it is still there. From a source tree the
//! extension API is patched to that tree's copy too, so an extension's
//! `olang-ext = "1.1"` and olang's are one crate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The folder under a project's root that holds its own olang.
pub const DIR: &str = ".olang";

/// One `[extensions]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Extension {
    /// The name olang.toml gives it (the Cargo dependency's name).
    pub name: String,
    /// The Cargo dependency, as an inline table's text.
    pub spec: String,
    /// For an extension written in Zig, its root source file: the crate
    /// `spec` names is the one `olang ext build` writes for it.
    pub zig: Option<PathBuf>,
}

impl Extension {
    /// The crate's name in Rust code: `my-ext` is `my_ext`.
    pub fn ident(&self) -> String {
        self.name.replace('-', "_")
    }
}

/// The `[extensions]` of the olang.toml in `root`, in order. Empty when
/// there is no manifest or no section.
pub fn extensions(root: &Path) -> Result<Vec<Extension>, String> {
    let path = root.join("olang.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(Vec::new());
    };
    let doc: toml::Table = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(section) = doc.get("extensions") else {
        return Ok(Vec::new());
    };
    let Some(table) = section.as_table() else {
        return Err("olang.toml: [extensions] must be a table of crates".into());
    };
    let mut out = Vec::new();
    for (name, value) in table {
        let ok_name = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !ok_name {
            return Err(format!("olang.toml: `{name}` is not a crate name"));
        }
        let spec = match value {
            toml::Value::String(v) => format!("{{ version = {} }}", toml::Value::String(v.clone())),
            toml::Value::Table(t) if t.contains_key("zig") => {
                let (spec, file) = zig_entry(root, name, t)?;
                out.push(Extension {
                    name: name.clone(),
                    spec,
                    zig: Some(file),
                });
                continue;
            }
            toml::Value::Table(t) => {
                const KEYS: &[&str] = &[
                    "version",
                    "git",
                    "branch",
                    "tag",
                    "rev",
                    "path",
                    "package",
                    "features",
                    "default-features",
                ];
                if let Some(k) = t.keys().find(|k| !KEYS.contains(&k.as_str())) {
                    return Err(format!(
                        "olang.toml: extension `{name}` has `{k}`; an extension takes {} (or `zig` alone)",
                        KEYS.join(", ")
                    ));
                }
                if !(t.contains_key("version") || t.contains_key("git") || t.contains_key("path")) {
                    return Err(format!(
                        "olang.toml: extension `{name}` needs a version, a git or a path"
                    ));
                }
                let mut t = t.clone();
                // a path is the project's, wherever cargo runs
                if let Some(toml::Value::String(p)) = t.get("path") {
                    let abs = root.join(p);
                    let abs = abs.canonicalize().unwrap_or(abs);
                    t.insert(
                        "path".into(),
                        toml::Value::String(abs.to_string_lossy().into()),
                    );
                }
                inline(&t)
            }
            _ => {
                return Err(format!(
                    "olang.toml: extension `{name}` is a version (\"1.2\") or a table ({{ path = \"...\" }})"
                ));
            }
        };
        out.push(Extension {
            name: name.clone(),
            spec,
            zig: None,
        });
    }
    Ok(out)
}

/// A `{ zig = "..." }` entry: the dependency on the crate `olang ext
/// build` writes for it, and its root Zig file.
fn zig_entry(root: &Path, name: &str, t: &toml::Table) -> Result<(String, PathBuf), String> {
    if let Some(k) = t.keys().find(|k| k.as_str() != "zig") {
        return Err(format!(
            "olang.toml: extension `{name}` has `zig` and `{k}`; a Zig extension takes `zig` alone"
        ));
    }
    let ok_module = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !ok_module {
        return Err(format!(
            "olang.toml: a Zig extension is listed by its module's name, and `{name}` is not one (lowercase letters, digits and _)"
        ));
    }
    let Some(toml::Value::String(p)) = t.get("zig") else {
        return Err(format!(
            "olang.toml: extension `{name}`: `zig` is the path of a .zig file, or of a folder with src/root.zig"
        ));
    };
    let given = root.join(p);
    let file = if given.is_dir() {
        given.join("src").join("root.zig")
    } else {
        given
    };
    if !file.is_file() {
        return Err(format!(
            "olang.toml: extension `{name}`: {} is not a Zig file (`zig` names a .zig file, or a folder with src/root.zig)",
            file.display()
        ));
    }
    let file = file.canonicalize().unwrap_or(file);
    let crate_dir = root.join(DIR).join("ext").join("zig").join(name);
    let spec = format!(
        "{{ path = {}, package = \"olang-zig-{}\" }}",
        toml::Value::String(crate_dir.to_string_lossy().into()),
        name.replace('_', "-")
    );
    Ok((spec, file))
}

/// The crate `olang ext build` writes for a Zig extension: (Cargo.toml,
/// build.rs, lib.rs).
pub fn zig_crate_files(name: &str, file: &Path) -> (String, String, String) {
    let version = env!("CARGO_PKG_VERSION");
    let cargo = format!(
        "# Written by `olang ext build` for the Zig extension `{name}`. Edits are\n\
         # lost at the next build.\n\
         [package]\nname = \"olang-zig-{pkg}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\nbuild = \"build.rs\"\n\n\
         [lib]\nname = \"{name}\"\npath = \"lib.rs\"\n\n\
         [dependencies]\nolang-ext = \"{version}\"\n\n\
         [build-dependencies]\nolang-ext = \"{version}\"\n",
        pkg = name.replace('_', "-")
    );
    let lit = format!("{:?}", file.to_string_lossy());
    let build = format!(
        "// Written by `olang ext build`: compiles {path} with Zig.\n\
         fn main() {{\n    olang_ext::zig::build(\"{name}\", {lit});\n}}\n",
        path = file.display(),
    );
    let lib = format!(
        "// Written by `olang ext build`: the Zig extension `{name}`, read across\n\
         // the C ABI.\n\
         olang_ext::zig_module!({name});\n"
    );
    (cargo, build, lib)
}

fn inline(t: &toml::Table) -> String {
    let parts: Vec<String> = t.iter().map(|(k, v)| format!("{k} = {v}")).collect();
    format!("{{ {} }}", parts.join(", "))
}

/// Where olang comes from for a project's build.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// crates.io's `olangc`, at this exact version.
    CratesIo(String),
    /// A source tree (its root, holding olang's Cargo.toml).
    Tree(PathBuf),
}

/// `OLANG_SOURCE`, else the tree this olang was built from if it is
/// still there, else crates.io.
pub fn source() -> Source {
    if let Ok(p) = std::env::var("OLANG_SOURCE")
        && !p.trim().is_empty()
    {
        return Source::Tree(PathBuf::from(p));
    }
    let built_from = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if is_olang_tree(&built_from) {
        return Source::Tree(built_from);
    }
    Source::CratesIo(env!("CARGO_PKG_VERSION").to_string())
}

fn is_olang_tree(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("Cargo.toml"))
        .is_ok_and(|t| t.contains("name = \"olang\"") && dir.join("olang-ext").is_dir())
}

/// How `olang ext build` builds.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// Cargo features of olang, in place of its defaults when
    /// `no_default_features` (a build without `gui`, say).
    pub features: Vec<String>,
    pub no_default_features: bool,
    /// The release profile (LTO, as olang's own releases are built), or
    /// a faster one for trying an extension out.
    pub release: bool,
}

/// What the build's stamp records: a change to any of it means the
/// project's olang is stale.
fn stamp_text(exts: &[Extension], source: &Source, opts: &BuildOptions) -> String {
    let mut s = format!(
        "olang {}\nsource {:?}\nfeatures {:?} {}\nrelease {}\n",
        env!("CARGO_PKG_VERSION"),
        source,
        opts.features,
        opts.no_default_features,
        opts.release
    );
    for e in exts {
        s.push_str(&format!("{} = {}\n", e.name, e.spec));
    }
    s
}

/// The Cargo project `olang ext build` writes: (Cargo.toml, main.rs).
pub fn project_files(exts: &[Extension], source: &Source, opts: &BuildOptions) -> (String, String) {
    let quote = |p: &Path| toml::Value::String(p.to_string_lossy().into()).to_string();
    let mut features = String::new();
    if opts.no_default_features {
        features.push_str(", default-features = false");
    }
    if !opts.features.is_empty() {
        let fs: Vec<String> = opts
            .features
            .iter()
            .map(|f| toml::Value::String(f.clone()).to_string())
            .collect();
        features.push_str(&format!(", features = [{}]", fs.join(", ")));
    }
    let olang_dep = match source {
        Source::CratesIo(v) => {
            format!("olang = {{ package = \"olangc\", version = \"={v}\"{features} }}")
        }
        Source::Tree(p) => format!("olang = {{ path = {}{features} }}", quote(p)),
    };
    let mut cargo = String::from(
        "# Written by `olang ext build` from olang.toml's [extensions]. Edits are\n\
         # lost at the next build.\n\
         [package]\nname = \"olang-project\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [[bin]]\nname = \"olang\"\npath = \"main.rs\"\n\n\
         [dependencies]\n",
    );
    cargo.push_str(&olang_dep);
    cargo.push('\n');
    for e in exts {
        cargo.push_str(&format!("{} = {}\n", e.name, e.spec));
    }
    // olang's own build settings: a dependency's [patch] and [profile]
    // do not reach the project that depends on it.
    if let Source::Tree(p) = source {
        cargo.push_str(&format!(
            "\n[patch.crates-io]\nim = {{ path = {} }}\naccesskit_macos = {{ path = {} }}\nolang-ext = {{ path = {} }}\nolang-ext-macros = {{ path = {} }}\n",
            quote(&p.join("vendor/im")),
            quote(&p.join("vendor/accesskit_macos")),
            quote(&p.join("olang-ext")),
            quote(&p.join("olang-ext-macros")),
        ));
    }
    cargo.push_str(
        "\n[profile.release]\nopt-level = 3\nlto = true\ncodegen-units = 1\npanic = \"unwind\"\ndebug = \"line-tables-only\"\nsplit-debuginfo = \"packed\"\n\n\
         [profile.quick]\ninherits = \"release\"\nlto = \"off\"\ncodegen-units = 16\nincremental = true\ndebug = false\n\n\
         [workspace]\n",
    );
    let installs: Vec<String> = exts
        .iter()
        .map(|e| format!("        {}::module(),", e.ident()))
        .collect();
    let main = format!(
        "// Written by `olang ext build`: this project's olang, with its Rust\n\
         // extensions installed before olang's own command line runs.\n\
         fn main() {{\n    \
             let modules = vec![\n{}\n    ];\n    \
             if let Err(e) = olang::ext::install(modules) {{\n        \
                 eprintln!(\"olang: {{e}}\");\n        \
                 std::process::exit(2);\n    \
             }}\n    \
             olang::cli::main();\n\
         }}\n",
        installs.join("\n")
    );
    (cargo, main)
}

/// The generated project's build.rs. What olang's own build.rs asks of the
/// linker does not reach a program that depends on it, so CoreAudio is
/// linked weakly here too: olang's library names two functions of macOS
/// 14.2 that it never calls, and olang starts on macOS 11.
const BUILD_SCRIPT: &str = r#"// Written by `olang ext build`: olang's library names two CoreAudio functions
// that only macOS 14.2 and later have, and never calls them. Linked weakly,
// they do not stop this olang from starting on an older one.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,CoreAudio");
    }
}
"#;

/// Build the project's olang. Returns where it is.
pub fn build(root: &Path, opts: &BuildOptions) -> Result<PathBuf, String> {
    let exts = extensions(root)?;
    if exts.is_empty() {
        return Err(format!(
            "{} lists no [extensions]: nothing to build",
            root.join("olang.toml").display()
        ));
    }
    let source = source();
    let dir = root.join(DIR).join("ext");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if exts.iter().any(|e| e.zig.is_some()) {
        olang_ext::zig::check_zig()?;
    }
    for e in &exts {
        if let Some(file) = &e.zig {
            let zdir = dir.join("zig").join(&e.name);
            std::fs::create_dir_all(&zdir).map_err(|e| format!("{}: {e}", zdir.display()))?;
            let (cargo, build, lib) = zig_crate_files(&e.name, file);
            write_if_changed(&zdir.join("Cargo.toml"), &cargo)?;
            write_if_changed(&zdir.join("build.rs"), &build)?;
            write_if_changed(&zdir.join("lib.rs"), &lib)?;
        }
    }
    let (cargo, main) = project_files(&exts, &source, opts);
    write_if_changed(&dir.join("Cargo.toml"), &cargo)?;
    write_if_changed(&dir.join("build.rs"), BUILD_SCRIPT)?;
    write_if_changed(&dir.join("main.rs"), &main)?;
    let ignore = root.join(DIR).join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(
            &ignore,
            "# a project's own olang: built, never committed\n*\n",
        );
    }

    let profile = if opts.release { "release" } else { "quick" };
    let target = dir.join("target");
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.arg("build")
        .arg("--profile")
        .arg(profile)
        .arg("--manifest-path")
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target);
    // a release build of the project's olang builds its Zig as fast as
    // it can; otherwise Zig keeps its safety checks
    if opts.release && std::env::var_os("OLANG_ZIG_OPTIMIZE").is_none() {
        cmd.env("OLANG_ZIG_OPTIMIZE", "ReleaseFast");
    }
    // the browser runtime olang embeds: the source tree's, when built
    if let Source::Tree(p) = &source {
        let wasm = p.join("target/wasm32-unknown-unknown/release/olang_playground.wasm");
        if wasm.is_file() && std::env::var_os("OLANG_WASM").is_none() {
            cmd.env("OLANG_WASM", wasm);
        }
    }
    let status = cmd.status().map_err(|e| {
        format!("olang ext build runs cargo, and it could not be started ({e}): install Rust from https://rustup.rs")
    })?;
    if !status.success() {
        return Err("cargo could not build this project's olang (its errors are above)".into());
    }
    let built = target.join(profile).join(exe("olang"));
    let bin_dir = root.join(DIR).join("bin");
    std::fs::create_dir_all(&bin_dir).map_err(|e| format!("{}: {e}", bin_dir.display()))?;
    let dest = bin_dir.join(exe("olang"));
    // replaced, not overwritten: a running copy keeps its file
    let tmp = bin_dir.join(exe("olang.new"));
    std::fs::copy(&built, &tmp).map_err(|e| format!("{}: {e}", built.display()))?;
    std::fs::rename(&tmp, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    std::fs::write(bin_dir.join("stamp"), stamp_text(&exts, &source, opts))
        .map_err(|e| format!("{e}"))?;
    Ok(dest)
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).is_ok_and(|t| t == text) {
        return Ok(());
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The project a command runs in: the folder of the program it names,
/// or the working folder, and upward to the nearest olang.toml.
pub fn project_root(args: &[String]) -> Option<PathBuf> {
    let file = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-') && (a.ends_with(".ol") || a.ends_with(".olmd")))
        .map(PathBuf::from)
        .filter(|p| p.exists());
    let start = match file {
        Some(f) => f.canonicalize().ok()?.parent()?.to_path_buf(),
        None => std::env::current_dir().ok()?,
    };
    crate::pkg::manifest::Manifest::find_root(&start)
}

/// What the olang on PATH does in a project with extensions.
#[derive(Debug, PartialEq)]
pub enum Handoff {
    /// No extensions here, or this is a project's olang already: run.
    Run,
    /// Hand the command to the project's olang.
    To(PathBuf),
    /// The project has extensions but no current olang of its own.
    Stale(String),
}

/// Whether a command in `args` runs here or in the project's olang.
/// `olang ext build` always runs here (it is how the project's olang is
/// made), `build` and `check` with `--native` (the native compiler links the
/// extensions itself), and every command when `OLANG_NO_HANDOFF` is set.
pub fn handoff(args: &[String]) -> Handoff {
    // a project's olang (one with extensions installed) never hands off
    if std::env::var_os("OLANG_NO_HANDOFF").is_some()
        || !crate::ext::installed().is_empty()
        || (args.get(1).is_some_and(|a| a == "ext") && args.get(2).is_some_and(|a| a == "build"))
        || crate::native_build::asked(args)
    {
        return Handoff::Run;
    }
    let Some(root) = project_root(args) else {
        return Handoff::Run;
    };
    let exts = match extensions(&root) {
        Ok(e) if e.is_empty() => return Handoff::Run,
        Ok(e) => e,
        // a malformed olang.toml is said by whatever reads it next
        Err(_) => return Handoff::Run,
    };
    let bin = root.join(DIR).join("bin").join(exe("olang"));
    let stamp = std::fs::read_to_string(root.join(DIR).join("bin").join("stamp")).ok();
    let current = bin.is_file()
        && stamp.as_deref().is_some_and(|s| {
            // the build's own options are in the stamp: compare the rest
            let listed: String = exts
                .iter()
                .map(|e| format!("{} = {}\n", e.name, e.spec))
                .collect();
            s.starts_with(&format!("olang {}\n", env!("CARGO_PKG_VERSION"))) && s.ends_with(&listed)
        });
    if current {
        return Handoff::To(bin);
    }
    let why = if bin.is_file() {
        "olang.toml's [extensions] (or this olang) changed since it was built"
    } else {
        "it has not been built"
    };
    Handoff::Stale(format!(
        "{} lists Rust extensions, and its own olang is not current: {why}.\n\
         Run `olang ext build` in {} (OLANG_NO_HANDOFF=1 runs without the extensions).",
        root.join("olang.toml").display(),
        root.display()
    ))
}

/// Run `bin` with this process's arguments and return its exit code
/// (on Unix, become it).
pub fn hand_to(bin: &Path, args: &[String]) -> i32 {
    let mut cmd = Command::new(bin);
    cmd.args(&args[1..]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = cmd.exec();
        eprintln!("olang: could not run {}: {e}", bin.display());
        1
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(e) => {
                eprintln!("olang: could not run {}: {e}", bin.display());
                1
            }
        }
    }
}

/// `olang ext list`: what this olang carries, module by module.
pub fn list() -> String {
    let mods = crate::ext::describe();
    if mods.is_empty() {
        return "this olang carries no Rust extensions (a project's own olang does: `olang ext build`)\n".into();
    }
    let mut by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut out = String::new();
    for (module, funcs) in mods {
        let lines = by.entry(module).or_default();
        for (f, caps) in funcs {
            lines.push(if caps.is_empty() {
                format!("  {module}.{f}")
            } else {
                format!("  {module}.{f}  [{}]", caps.join(", "))
            });
        }
    }
    for (module, lines) in by {
        out.push_str(module);
        out.push('\n');
        for l in lines {
            out.push_str(&l);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(toml: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("olang.toml"), toml).unwrap();
        std::fs::write(dir.path().join("main.ol"), "println(1)\n").unwrap();
        dir
    }

    const HEAD: &str = "[package]\nname = \"p\"\nversion = \"0.1.0\"\n";

    #[test]
    fn extensions_are_read_in_order_with_paths_made_absolute() {
        let dir = project(&format!(
            "{HEAD}[extensions]\nimage = \"1.2\"\nmy-ext = {{ path = \"rust/my\", features = [\"x\"] }}\nremote = {{ git = \"https://example.com/r\", tag = \"v1\" }}\n"
        ));
        let exts = extensions(dir.path()).unwrap();
        let names: Vec<_> = exts.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["image", "my-ext", "remote"]);
        assert_eq!(exts[0].spec, "{ version = \"1.2\" }");
        assert_eq!(exts[1].ident(), "my_ext");
        let abs = dir.path().join("rust/my");
        assert!(
            exts[1]
                .spec
                .contains(&format!("path = \"{}\"", abs.display())),
            "{}",
            exts[1].spec
        );
        assert!(exts[2].spec.contains("tag = \"v1\""));
    }

    #[test]
    fn a_malformed_entry_is_refused_naming_it() {
        let dir = project(&format!("{HEAD}[extensions]\nx = {{ paht = \"a\" }}\n"));
        let e = extensions(dir.path()).unwrap_err();
        assert!(e.contains("extension `x` has `paht`"), "{e}");
        let dir = project(&format!("{HEAD}[extensions]\nx = {{ features = [] }}\n"));
        let e = extensions(dir.path()).unwrap_err();
        assert!(e.contains("needs a version, a git or a path"), "{e}");
        let dir = project(&format!("{HEAD}[extensions]\nx = 3\n"));
        assert!(extensions(dir.path()).is_err());
        // no section, no manifest: none
        let dir = project(HEAD);
        assert!(extensions(dir.path()).unwrap().is_empty());
        let empty = tempfile::tempdir().unwrap();
        assert!(extensions(empty.path()).unwrap().is_empty());
    }

    #[test]
    fn a_zig_extension_is_read_as_the_crate_ext_build_writes_for_it() {
        let dir = project(&format!(
            "{HEAD}[extensions]\nstrdist = {{ zig = \"zig/strdist.zig\" }}\nfolder = {{ zig = \"zf\" }}\n"
        ));
        std::fs::create_dir_all(dir.path().join("zig")).unwrap();
        std::fs::write(dir.path().join("zig/strdist.zig"), "").unwrap();
        std::fs::create_dir_all(dir.path().join("zf/src")).unwrap();
        std::fs::write(dir.path().join("zf/src/root.zig"), "").unwrap();
        let exts = extensions(dir.path()).unwrap();
        assert_eq!(exts[0].name, "strdist");
        assert!(exts[0].zig.as_ref().unwrap().ends_with("zig/strdist.zig"));
        assert!(
            exts[0].spec.contains(".olang/ext/zig/strdist\""),
            "{}",
            exts[0].spec
        );
        assert!(exts[0].spec.contains("package = \"olang-zig-strdist\""));
        assert!(exts[1].zig.as_ref().unwrap().ends_with("zf/src/root.zig"));
        // the project's main installs it by its name, as a Rust crate
        let (_, main) = project_files(
            &exts,
            &Source::CratesIo("1.2.0".into()),
            &BuildOptions::default(),
        );
        assert!(main.contains("strdist::module(),"), "{main}");
        let (cargo, build, lib) = zig_crate_files("strdist", exts[0].zig.as_ref().unwrap());
        assert!(cargo.contains("name = \"olang-zig-strdist\""), "{cargo}");
        assert!(cargo.contains("[lib]\nname = \"strdist\""), "{cargo}");
        assert!(
            cargo.contains("[build-dependencies]\nolang-ext = "),
            "{cargo}"
        );
        assert!(
            build.contains("olang_ext::zig::build(\"strdist\", \""),
            "{build}"
        );
        assert!(lib.contains("olang_ext::zig_module!(strdist);"), "{lib}");
    }

    #[test]
    fn a_malformed_zig_entry_is_refused_naming_it() {
        let dir = project(&format!(
            "{HEAD}[extensions]\ns = {{ zig = \"nope.zig\" }}\n"
        ));
        let e = extensions(dir.path()).unwrap_err();
        assert!(
            e.contains("extension `s`") && e.contains("is not a Zig file"),
            "{e}"
        );
        let dir = project(&format!(
            "{HEAD}[extensions]\ns = {{ zig = \"a.zig\", version = \"1\" }}\n"
        ));
        let e = extensions(dir.path()).unwrap_err();
        assert!(e.contains("takes `zig` alone"), "{e}");
        let dir = project(&format!(
            "{HEAD}[extensions]\nmy-ext = {{ zig = \"a.zig\" }}\n"
        ));
        let e = extensions(dir.path()).unwrap_err();
        assert!(e.contains("listed by its module's name"), "{e}");
    }

    #[test]
    fn the_project_installs_each_extension_and_runs_olang_s_command_line() {
        let exts = vec![
            Extension {
                name: "image".into(),
                spec: "{ version = \"1.2\" }".into(),
                zig: None,
            },
            Extension {
                name: "my-ext".into(),
                spec: "{ path = \"/x\" }".into(),
                zig: None,
            },
        ];
        let opts = BuildOptions {
            features: vec!["native".into()],
            no_default_features: true,
            release: false,
        };
        let (cargo, main) = project_files(&exts, &Source::CratesIo("1.2.0".into()), &opts);
        assert!(cargo.contains("olang = { package = \"olangc\", version = \"=1.2.0\", default-features = false, features = [\"native\"] }"), "{cargo}");
        assert!(cargo.contains("image = { version = \"1.2\" }\nmy-ext = { path = \"/x\" }\n"));
        assert!(!cargo.contains("[patch.crates-io]"));
        // cargo finds build.rs by its name. The native compiler starts from
        // this manifest too, in a folder without one.
        assert!(!cargo.contains("build.rs"), "{cargo}");
        assert!(main.contains("image::module(),") && main.contains("my_ext::module(),"));
        assert!(
            main.contains("olang::ext::install(modules)") && main.contains("olang::cli::main();")
        );
        // from a source tree: olang and the extension API both come from it
        let (cargo, _) = project_files(
            &exts,
            &Source::Tree("/src/olang".into()),
            &BuildOptions::default(),
        );
        assert!(
            cargo.contains("olang = { path = \"/src/olang\" }"),
            "{cargo}"
        );
        assert!(cargo.contains("olang-ext = { path = \"/src/olang/olang-ext\" }"));
        assert!(cargo.contains("im = { path = \"/src/olang/vendor/im\" }"));
    }

    #[test]
    fn a_project_with_extensions_hands_off_only_to_a_current_olang() {
        let dir = project(&format!(
            "{HEAD}[extensions]\nfastmath = {{ path = \"f\" }}\n"
        ));
        let main = dir.path().join("main.ol").to_string_lossy().to_string();
        let args = vec!["olang".to_string(), main.clone()];
        assert!(matches!(handoff(&args), Handoff::Stale(w) if w.contains("has not been built")));
        // `olang ext build` itself always runs here
        let build = vec![
            "olang".to_string(),
            "ext".into(),
            "build".into(),
            main.clone(),
        ];
        assert_eq!(handoff(&build), Handoff::Run);
        // a built olang, stamped with what olang.toml lists now; the
        // hand-off names the project by its canonical folder (on macOS
        // the temporary folder is reached through the /var symlink)
        let root = dir.path().canonicalize().unwrap();
        let bin_dir = root.join(DIR).join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bin = bin_dir.join(exe("olang"));
        std::fs::write(&bin, "").unwrap();
        let exts = extensions(&root).unwrap();
        let stamp = stamp_text(
            &exts,
            &Source::CratesIo("x".into()),
            &BuildOptions::default(),
        );
        std::fs::write(bin_dir.join("stamp"), &stamp).unwrap();
        assert_eq!(handoff(&args), Handoff::To(bin));
        // olang.toml changed since: stale again
        std::fs::write(
            dir.path().join("olang.toml"),
            format!("{HEAD}[extensions]\nfastmath = {{ path = \"g\" }}\n"),
        )
        .unwrap();
        assert!(matches!(handoff(&args), Handoff::Stale(w) if w.contains("changed since")));
        // and a project without extensions just runs
        let plain = project(HEAD);
        let p = plain.path().join("main.ol").to_string_lossy().to_string();
        assert_eq!(handoff(&["olang".to_string(), p]), Handoff::Run);
    }
}
