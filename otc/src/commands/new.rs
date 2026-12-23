//! `otc new` — scaffold a project the current toolchain understands: an
//! `olang.toml` in the `olang::pkg` manifest format plus working source,
//! in the standard layout (docs/packages.md, "The standard layout").
//!
//! A kind (`--kind`, see `super::kinds`) decides the first files and the
//! shelf libraries the manifest names: entries at the package root
//! (`main.ol` for a program, `index.ol` for a library's face), the code
//! under `lib/` (or the layers `core/` and `face/` for a program with a
//! window), suites in `tests/`. `--lib` and `--web` are kinds' old names.
//!
//! The whole project is planned before anything is written, so
//! `--dry-run --format json` answers every file and its text: what an
//! editor shows before it creates a project.

use super::kinds::{self, Kind};
use super::{Changes, ctx};
use anyhow::{Context, Result};
use olang::pkg::manifest::{Dependency, Manifest, PackageMeta};
use semver::Version;
use std::fs;
use std::path::{Path, PathBuf};

/// What `otc new` was asked for, besides the name.
#[derive(Default)]
pub struct Options {
    pub kind: Option<String>,
    pub lib: bool,
    pub web: bool,
    pub web_bare: bool,
    /// The folder the project's folder is made in (the working folder by default).
    pub dir: Option<PathBuf>,
    /// Shelf libraries the manifest names besides the kind's.
    pub with: Vec<String>,
    pub git: bool,
    pub claude_md: bool,
    pub verify: bool,
    /// `olang = "<major.minor>"` under [package]: the olang it was made for.
    pub pin: bool,
}

/// A project planned: every file with its text, before any is written.
struct Plan {
    kind: Kind,
    ident: String,
    root: PathBuf,
    files: Vec<(String, String)>,
    libraries: Vec<String>,
}

pub fn execute(name: String, options: Options, verbose: bool) -> Result<()> {
    let kind = choose_kind(&options)?;
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return Err(anyhow::anyhow!(
            "Project name must be a plain directory name, got '{}'",
            name
        ));
    }
    // The directory keeps the name as typed; the package is imported by
    // an identifier, so hyphens become underscores in the manifest and in
    // every `use` line printed below (Rust's crate convention). A name
    // that cannot be made into an identifier is refused up front rather
    // than scaffolding a package nothing can import.
    let ident = import_identifier(&name)?;
    let parent = options.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    if !parent.is_dir() {
        return Err(anyhow::anyhow!("'{}' is not a folder", parent.display()));
    }
    let root = parent.join(&name);
    if root.exists() && !is_empty_dir(&root) {
        return Err(anyhow::anyhow!(
            "Directory '{}' already exists",
            root.display()
        ));
    }
    let plan = plan_project(kind, &ident, root, &options)?;

    if ctx().dry_run || ctx().json {
        return answer_plan(&name, &plan, &options);
    }
    write_plan(&plan, &options, verbose)?;
    narrate(&name, &plan);
    Ok(())
}

/// The kind asked for, by `--kind` or an old flag; a CLI program when none.
fn choose_kind(options: &Options) -> Result<Kind> {
    let flags = [options.lib, options.web, options.web_bare]
        .iter()
        .filter(|b| **b)
        .count();
    if flags > 1 || (flags == 1 && options.kind.is_some()) {
        return Err(anyhow::anyhow!(
            "--kind, --lib, --web, and --web-bare are different shapes; pick one"
        ));
    }
    if options.lib {
        return Ok(Kind::Library);
    }
    if options.web {
        return Ok(Kind::Web);
    }
    if options.web_bare {
        return Ok(Kind::WebBare);
    }
    match &options.kind {
        None => Ok(Kind::Cli),
        Some(word) => Kind::parse(word).ok_or_else(|| {
            anyhow::anyhow!(
                "'{}' is not a kind of project; the kinds are {}",
                word,
                kinds::KINDS
                    .iter()
                    .map(|(_, n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }),
    }
}

fn is_empty_dir(path: &Path) -> bool {
    path.is_dir()
        && fs::read_dir(path)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false)
}

/// Every file the project starts with, the manifest first, each `.ol`
/// parse-checked: the scaffold's promise is code the parser takes.
fn plan_project(kind: Kind, ident: &str, root: PathBuf, options: &Options) -> Result<Plan> {
    let mut libraries: Vec<String> = Vec::new();
    for name in kind
        .libraries()
        .iter()
        .map(|s| s.to_string())
        .chain(options.with.iter().map(|s| s.trim().to_string()))
    {
        if name.is_empty() {
            continue;
        }
        if name.contains(['/', '\\', '@']) {
            return Err(anyhow::anyhow!(
                "--with takes libraries on your shelf by name, got '{}' (add a folder, a version or a GitHub library after, with otc add)",
                name
            ));
        }
        if !libraries.contains(&name) {
            libraries.push(name);
        }
    }
    let mut dependencies = std::collections::BTreeMap::new();
    for name in &libraries {
        dependencies.insert(
            name.clone(),
            Dependency::Shelf {
                shelf: name.clone(),
                version: None,
            },
        );
    }
    let pin = options.pin.then(|| {
        let v = Version::parse(olang::version::VERSION).unwrap_or(Version::new(1, 0, 0));
        format!("{}.{}", v.major, v.minor)
    });
    let manifest = Manifest {
        package: PackageMeta {
            name: ident.to_string(),
            version: Version::new(0, 1, 0),
            description: None,
            authors: Vec::new(),
            license: None,
            assets: Vec::new(),
            public: Vec::new(),
            olang: pin,
            lock: None,
        },
        dependencies,
        capabilities: None,
        check: None,
    };
    let mut manifest_text = manifest.to_toml();
    if kind == Kind::Extension {
        manifest_text.push_str(&kinds::extensions_table(ident));
    }

    let mut files: Vec<(String, String)> = vec![("olang.toml".to_string(), manifest_text)];
    let own = match kind {
        Kind::Web => super::web::files(ident),
        Kind::WebBare => super::web::bare_files(ident),
        _ => kinds::kind_files(kind, ident),
    };
    let has_readme = own.iter().any(|(rel, _)| rel == "README.md");
    files.extend(own);
    if options.verify {
        files.push(("tools/verify.sh".to_string(), kinds::verify_sh(kind)));
    }
    if options.claude_md {
        files.push(("CLAUDE.md".to_string(), kinds::claude_md(kind, ident)));
    }
    if !has_readme {
        let listed: Vec<String> = files
            .iter()
            .map(|(rel, _)| rel.clone())
            .filter(|rel| rel != "olang.toml" && !rel.ends_with(".gitkeep"))
            .chain(std::iter::once("README.md".to_string()))
            .collect();
        files.push(("README.md".to_string(), kinds::readme(kind, ident, &listed)));
    }
    files.push((".gitignore".to_string(), kinds::gitignore(kind)));

    for (rel, text) in &files {
        if super::web::parse_checked(rel) {
            olang::parser::Parser::new()
                .parse(text)
                .map_err(|e| anyhow::anyhow!("Generated {} does not parse: {}", rel, e))?;
        }
    }
    Ok(Plan {
        kind,
        ident: ident.to_string(),
        root,
        files,
        libraries,
    })
}

/// `--dry-run` or `--format json`: the plan as otc's change answer, with
/// every file's text in `now.files`. Without `--dry-run` it is written too.
fn answer_plan(name: &str, plan: &Plan, options: &Options) -> Result<()> {
    if !ctx().dry_run {
        write_plan(plan, options, false)?;
    }
    let mut changes = Changes::new("new");
    for (rel, _) in &plan.files {
        changes.push("write", rel.clone(), String::new());
    }
    if options.git {
        changes.push("run", "git init", String::new());
    }
    let root = absolute(&plan.root);
    changes.finish(serde_json::json!({
        "name": name,
        "package": plan.ident,
        "root": root.display().to_string(),
        "kind": plan.kind.name(),
        "summary": plan.kind.summary(),
        "entry": plan.kind.entry(),
        "run": plan.kind.run_line(),
        "use": format!("use {}", plan.ident),
        "libraries": plan.libraries,
        "files": plan.files.iter().map(|(rel, text)| serde_json::json!({ "path": rel, "text": text })).collect::<Vec<_>>(),
        "next": next_steps(plan),
    }));
    Ok(())
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|here| here.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn next_steps(plan: &Plan) -> Vec<String> {
    let mut steps = Vec::new();
    if !plan.libraries.is_empty() {
        steps.push("otc install".to_string());
    }
    if plan.kind == Kind::Extension {
        steps.push("olang ext build".to_string());
    }
    steps.push(plan.kind.run_line().to_string());
    steps.push("olang test".to_string());
    steps
}

fn write_plan(plan: &Plan, options: &Options, verbose: bool) -> Result<()> {
    let root = &plan.root;
    if !root.exists() {
        fs::create_dir(root)
            .with_context(|| format!("Failed to create directory '{}'", root.display()))?;
    }
    for (rel, text) in &plan.files {
        let path = root.join(rel);
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)
                .with_context(|| format!("Failed to create {}", folder.display()))?;
        }
        fs::write(&path, text).with_context(|| format!("Failed to write {}", rel))?;
        if rel.ends_with(".sh") {
            make_executable(&path);
        }
        if verbose {
            println!("  wrote {}", rel);
        }
    }
    if matches!(plan.kind, Kind::Web | Kind::WebBare) {
        fs::create_dir_all(root.join("static")).context("Failed to create static directory")?;
        // the web SDK's `serve` sends the runtime olang carries
        if plan.kind == Kind::WebBare
            && let Some(found) = super::web::wasm_runtime()
        {
            fs::copy(&found, root.join("static/olang_playground.wasm"))
                .with_context(|| format!("Failed to copy {}", found.display()))?;
        }
    }
    if options.git {
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .context("Failed to run git init")?;
        if !status.success() {
            return Err(anyhow::anyhow!("git init failed in {}", root.display()));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

fn narrate(name: &str, plan: &Plan) {
    let what = match plan.kind {
        Kind::Library => "library".to_string(),
        Kind::Cli => "project".to_string(),
        Kind::Web => "web app on the web SDK".to_string(),
        Kind::WebBare => "web app (bare stdlib shape)".to_string(),
        other => format!("{} project", other.name()),
    };
    println!("Created new olang {}: {}", what, name);
    if plan.ident != name {
        println!(
            "   (imported as `use {}` — the package name is an identifier)",
            plan.ident
        );
    }
    println!();
    println!("Get started:");
    println!("   cd {}", plan.root.display());
    for step in next_steps(plan) {
        println!("   {}", step);
    }
    if plan.kind.is_library() {
        println!();
        println!("Use it from another package:");
        println!(
            "   otc add ../{}  # or: otc shelf add ../{} then otc add by name",
            name, name
        );
        println!("   use {} {{ greet }}", plan.ident);
    }
    if plan.kind == Kind::WebBare && super::web::wasm_runtime().is_none() {
        println!("   NOTE: no olang_playground.wasm found on this machine — the API works,");
        println!("   the browser frontend needs it. README.md says how to supply one.");
    }
    git_hint(&plan.root);
}

/// The identifier a package is imported by: the directory name with `-`
/// as `_`. Anything else that is not identifier-shaped is refused.
fn import_identifier(name: &str) -> Result<String> {
    let ident = name.replace('-', "_");
    let mut chars = ident.chars();
    let head_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !head_ok || !rest_ok || ident == "_" {
        return Err(anyhow::anyhow!(
            "'{}' cannot be a package name: it is imported as an identifier, so use letters, \
             digits, `_`, and `-` (hyphens become underscores), starting with a letter",
            name
        ));
    }
    Ok(ident)
}

/// The tool narrates next steps; version control is one of them. A new
/// project outside any repository gets one line saying so.
fn git_hint(root: &Path) {
    let inside_repo = root
        .canonicalize()
        .ok()
        .map(|p| p.ancestors().any(|a| a.join(".git").exists()))
        .unwrap_or(false);
    if !inside_repo {
        println!("   git init             # not a git repository yet");
    }
}

/// `otc new --kinds`: every kind with its line, and as data
/// `#{ format: 1, kind: "kinds", kinds: [#{ name, summary, entry, libraries, run }] }`.
pub fn list_kinds() -> Result<()> {
    if ctx().json {
        super::emit(serde_json::json!({
            "format": 1,
            "kind": "kinds",
            "kinds": kinds::KINDS.iter().map(|(k, name, summary)| serde_json::json!({
                "name": name, "summary": summary, "entry": k.entry(),
                "libraries": k.libraries(), "run": k.run_line(),
            })).collect::<Vec<_>>(),
        }));
        return Ok(());
    }
    for (_, name, summary) in kinds::KINDS.iter() {
        println!("{name:<10} {summary}");
    }
    Ok(())
}
