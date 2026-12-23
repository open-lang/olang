//! What native builds need on this machine, and a project's settings for
//! them: `otc toolchain native`, `otc native show | set`, and what
//! `otc status`, `otc doctor` and `otc clean` say of both.
//!
//! Each olang version has its own native files, in the toolchain's folder
//! (`lib/olang/native`: the compiler, its runtime and `native.json`), so
//! switching the version switches them too. The C compiler is the
//! system's; otc looks for it and never installs one.

use super::releases::{self, toolchains_dir};
use super::{Changes, ctx, emit, fail};
use crate::say;
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use olang::native_build::c_compiler::{self, CCompiler};
use olang::native_build::{
    self, FOLDER, FileRecord, MANIFEST, Manifest, RUNTIME,
    settings::{KEYS, Settings},
};
use std::path::{Path, PathBuf};

/// The runtime for programs without windows; not every folder has it.
const LEAN_RUNTIME: &str = "libolang_aot_runtime_lean.a";

/// The system libraries a released runtime needs; a checkout's build has
/// no such files.
const LINKS: [&str; 2] = [
    "libolang_aot_runtime.link",
    "libolang_aot_runtime_lean.link",
];

/// Whether the olang that runs here can build native programs.
pub struct State {
    pub folder: Option<PathBuf>,
    /// Why the native files cannot be used: None without any.
    pub files_problem: Option<String>,
    pub c_compiler: Result<CCompiler, String>,
}

impl State {
    /// Of the olang `now_running` describes.
    pub fn of(now: &serde_json::Value) -> State {
        let (olang, version) = (now["olang"].as_str(), now["olang_version"].as_str());
        let folder = olang
            .zip(version)
            .and_then(|(olang, version)| native_build::folder_of(Path::new(olang), version));
        State {
            files_problem: folder
                .as_deref()
                .zip(version)
                .and_then(|(dir, version)| native_build::unfit(dir, version)),
            folder,
            c_compiler: c_compiler::find(None).and_then(|found| found.probe().map(|()| found)),
        }
    }

    /// The machines native builds work for.
    pub fn targets(&self) -> Vec<String> {
        let ready =
            self.folder.is_some() && self.files_problem.is_none() && self.c_compiler.is_ok();
        if ready {
            vec![native_build::target()]
        } else {
            Vec::new()
        }
    }

    pub fn json(&self) -> serde_json::Value {
        let found = self.c_compiler.as_ref().ok();
        serde_json::json!({
            "ready": !self.targets().is_empty(),
            "targets": self.targets(),
            "folder": self.folder.as_ref().map(|dir| dir.display().to_string()),
            "files_problem": self.files_problem,
            "c_compiler": found.map(|cc| serde_json::json!({ "name": cc.name, "path": cc.path.display().to_string() })),
            "c_compiler_problem": self.c_compiler.as_ref().err(),
        })
    }

    /// One line for `otc status`.
    pub fn words(&self) -> String {
        match (&self.folder, &self.files_problem, &self.c_compiler) {
            (None, ..) => match native_build::unreleased() {
                Some(_) => "native builds: not available for this machine".into(),
                None => format!("native builds: not installed (`{}`)", native_build::INSTALL),
            },
            (_, Some(why), _) => {
                format!("native builds: not working: {why} (`otc doctor --fix` repairs it)")
            }
            (.., Err(why)) => format!("native builds: not working: {}", why.replace('\n', " ")),
            (.., Ok(cc)) => format!(
                "native builds: ready for {}, with {}",
                native_build::target(),
                cc.path.display()
            ),
        }
    }
}

/// The native folder of an installed version.
fn folder_in(version: &str) -> Result<PathBuf> {
    Ok(toolchains_dir()?.join(version).join(FOLDER))
}

/// Why the files in `dir` are not those that were installed for `version`,
/// checksums compared.
fn damage(dir: &Path, version: &str) -> Option<String> {
    if let Some(why) = native_build::unfit(dir, version) {
        return Some(why);
    }
    let manifest = native_build::manifest_of(dir).ok().flatten()?;
    let changed = manifest.files.iter().find(|(name, record)| {
        releases::sha256_of(&dir.join(name)).map_or(true, |sum| sum != record.sha256)
    });
    changed.map(|(name, _)| {
        format!(
            "{name} in {} is not the file that was installed",
            dir.display()
        )
    })
}

/// `otc doctor`: each version's native files, and the C compiler when
/// there are any. Returns (problems, fixed).
pub fn doctor(now: &serde_json::Value, fix: bool) -> (usize, usize) {
    let (mut problems, mut fixed) = (0, 0);
    let versions = super::update::installed();
    let managed: Vec<(String, PathBuf)> = versions
        .into_iter()
        .filter_map(|v| {
            folder_in(&v)
                .ok()
                .filter(|dir| dir.is_dir())
                .map(|dir| (v, dir))
        })
        .collect();
    for (version, dir) in &managed {
        let Some(why) = damage(dir, version) else {
            println!("✓ native files of olang {version}: as installed");
            continue;
        };
        if !fix {
            println!("✗ {why} (--fix installs them again)");
            problems += 1;
            continue;
        }
        match install(version, None) {
            Ok(_) => {
                println!("✓ installed the native files of olang {version} again ({why})");
                fixed += 1;
            }
            Err(e) => {
                println!("✗ {why}, and they could not be installed again: {e:#}");
                problems += 1;
            }
        }
    }
    let state = State::of(now);
    if managed.is_empty() && state.folder.is_none() {
        match native_build::unreleased() {
            Some(why) => println!("  note: {why}"),
            None => println!(
                "  note: native builds are not installed (`{}` installs them)",
                native_build::INSTALL
            ),
        }
        return (problems, fixed);
    }
    match &state.c_compiler {
        Ok(cc) => println!("✓ C compiler for native builds: {}", cc.path.display()),
        Err(why) => {
            println!("✗ {}", why.replace('\n', "\n    "));
            problems += 1;
        }
    }
    (problems, fixed)
}

/// `otc toolchain native [VERSION] [--from FOLDER]`.
pub fn toolchain(version: Option<&str>, from: Option<&Path>) -> Result<()> {
    let version = match version {
        Some(v) => {
            releases::toolchain_name(v).map_err(|e| fail(format!("{e:#}"), "otc toolchain list"))?
        }
        None => match super::update::default_toolchain()? {
            Some(v) => v,
            None => super::update::now_running()["olang_version"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| {
                    fail(
                        "no olang is on PATH, so there is no version to install native files for",
                        "otc use latest",
                    )
                })?,
        },
    };
    if let Some(linked) = olang::pkg::toolchain::Toolchains::load()
        .linked
        .get(&version)
    {
        return Err(fail(
            format!(
                "'{version}' is a linked build, which uses the native files built in its checkout"
            ),
            format!(
                "cargo build --release -p olang-aot -p olang-aot-runtime (in {})",
                linked.checkout.display()
            ),
        ));
    }
    let dir = folder_in(&version)?;
    let mut changes = Changes::new("toolchain native");
    if from.is_none() && dir.is_dir() && damage(&dir, &version).is_none() {
        say!(
            "olang {version} has its native files already ({})",
            dir.display()
        );
    } else {
        changes.push(
            "install",
            format!("the native files of olang {version}"),
            dir.display().to_string(),
        );
        if !ctx().dry_run {
            install(&version, from).map_err(|e| fail(format!("{e:#}"), "otc doctor"))?;
        }
    }
    if let Err(why) = c_compiler::find(None).and_then(|cc| cc.probe()) {
        say!("{why}");
    }
    let state = State::of(&super::update::now_running());
    changes.finish(serde_json::json!({ "native": state.json() }));
    Ok(())
}

/// Install the native files of a version just installed, when another
/// version here has its own: the person builds native programs.
pub fn follow(version: &str) {
    let used = super::update::installed()
        .iter()
        .any(|v| v != version && folder_in(v).is_ok_and(|dir| dir.is_dir()));
    if used && let Err(e) = install(version, None) {
        say!(
            "note: the native files of olang {version} were not installed: {e:#} (`otc toolchain native {version}`)"
        );
    }
}

/// Put `version`'s native files in its folder: those of the release, or
/// those a build left in `from`. They are checked beside it first, so a
/// failed install leaves the old ones.
fn install(version: &str, from: Option<&Path>) -> Result<PathBuf> {
    let dir = folder_in(version)?;
    let staging = toolchains_dir()?.join(format!(".staging-native-{version}"));
    let _ = std::fs::remove_dir_all(&staging);
    let placed = (|| {
        let files = match from {
            Some(from) => take_built(from, &staging, version)?,
            None => {
                if let Some(why) = native_build::unreleased() {
                    bail!("{why}");
                }
                let name = format!("olang-native-{version}-{}", native_build::target());
                releases::unpack(version, &format!("{name}.tar.gz"), &staging)?;
                staging.join(name)
            }
        };
        if native_build::manifest_of(&files)
            .map_err(anyhow::Error::msg)?
            .is_none()
        {
            bail!(
                "the native files of olang {version} came without {MANIFEST}, so nothing was installed"
            );
        }
        if let Some(why) = damage(&files, version) {
            bail!("{why}, so nothing was installed");
        }
        std::fs::create_dir_all(
            dir.parent()
                .context("the toolchains folder has no parent")?,
        )?;
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&files, &dir)
            .with_context(|| format!("moving the files to {}", dir.display()))
    })();
    let _ = std::fs::remove_dir_all(&staging);
    placed.map(|()| dir)
}

/// Copy a build's native files (a checkout's `target/release`) and write
/// the manifest they have once installed.
fn take_built(from: &Path, staging: &Path, version: &str) -> Result<PathBuf> {
    let compiler = native_build::compiler_name();
    let said = std::process::Command::new(from.join(compiler))
        .arg("--version")
        .output()
        .with_context(|| format!("running {}", from.join(compiler).display()))?;
    let built_for = String::from_utf8_lossy(&said.stdout)
        .split_whitespace()
        .nth(1)
        .unwrap_or("?")
        .to_string();
    if built_for != version {
        bail!(
            "{} has the native files of olang {built_for}, not {version}",
            from.display()
        );
    }
    std::fs::create_dir_all(staging)?;
    let mut files = std::collections::BTreeMap::new();
    for name in [compiler, RUNTIME, LEAN_RUNTIME, LINKS[0], LINKS[1]] {
        let source = from.join(name);
        if ![compiler, RUNTIME].contains(&name) && !source.is_file() {
            continue;
        }
        let size = std::fs::copy(&source, staging.join(name))
            .with_context(|| format!("copying {}", source.display()))?;
        files.insert(
            name.to_string(),
            FileRecord {
                size,
                sha256: releases::sha256_of(&staging.join(name))?,
            },
        );
    }
    let manifest = Manifest {
        format: 1,
        olang: version.into(),
        target: native_build::target(),
        files,
    };
    std::fs::write(
        staging.join(MANIFEST),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    Ok(staging.to_path_buf())
}

#[derive(Subcommand)]
pub enum NativeCommand {
    /// This project's settings for `olang build --native`, the defaults
    /// filled in.
    ///
    /// Example: otc native show --format json
    Show,
    /// Change settings in olang.toml: KEY=VALUE, lists with commas, and
    /// nothing after the = for the default.
    ///
    /// Example: otc native set release.opt=3 capabilities=files_read,time
    Set {
        /// The settings, as `release.opt=3`
        #[arg(value_name = "KEY=VALUE", required_unless_present = "from")]
        settings: Vec<String>,
        /// Take every setting from this file, as `otc native show --format
        /// json` writes them (`-`: standard input)
        #[arg(long, value_name = "FILE", conflicts_with = "settings")]
        from: Option<PathBuf>,
    },
}

impl NativeCommand {
    pub fn execute(self) -> Result<()> {
        let root = super::project::require_root()?;
        let settings = Settings::load(&root)
            .map_err(|e| fail(e, "otc native set KEY=VALUE (or edit olang.toml)"))?;
        match self {
            NativeCommand::Show => show(&root, &settings),
            NativeCommand::Set {
                settings: wanted,
                from,
            } => {
                let changed = match from {
                    Some(file) => read_settings(&file)?,
                    None => wanted.iter().try_fold(settings.clone(), |settings, one| {
                        let (key, value) = one
                            .split_once('=')
                            .ok_or_else(|| fail(format!("`{one}` is not KEY=VALUE"), EXAMPLE))?;
                        settings
                            .with(key.trim(), value.trim())
                            .map_err(|e| fail(e, "otc native show"))
                    })?,
                };
                set(&root, &settings, &changed)
            }
        }
    }
}

const EXAMPLE: &str = "otc native set release.opt=3";

fn read_settings(file: &Path) -> Result<Settings> {
    let text = if file == Path::new("-") {
        std::io::read_to_string(std::io::stdin())
    } else {
        std::fs::read_to_string(file)
    };
    let refuse = |why: String| {
        fail(
            format!("{}: {why}", file.display()),
            "otc native show --format json",
        )
    };
    let mut value: serde_json::Value =
        serde_json::from_str(&text.map_err(|e| refuse(e.to_string()))?)
            .map_err(|e| refuse(e.to_string()))?;
    let settings = if value["kind"] == "native-settings" {
        value["settings"].take()
    } else {
        value
    };
    Settings::of_json(&settings.to_string()).map_err(refuse)
}

fn show(root: &Path, settings: &Settings) -> Result<()> {
    if ctx().json {
        emit(serde_json::json!({
            "format": 1,
            "kind": "native-settings",
            "root": root.display().to_string(),
            "settings": settings,
            "dev": settings.profile(true),
            "release": settings.profile(false),
        }));
        return Ok(());
    }
    for (key, what) in KEYS {
        println!("{key:<14} {:<24} {what}", shown(settings, key));
    }
    Ok(())
}

/// A setting as `set` takes it, or the default in brackets.
fn shown(settings: &Settings, key: &str) -> String {
    let value = settings.value(key);
    if value.is_empty() {
        format!("({})", settings.default_of(key))
    } else {
        value
    }
}

/// A setting in a sentence.
fn in_words(settings: &Settings, key: &str) -> String {
    let value = settings.value(key);
    if value.is_empty() {
        format!("{} by default", settings.default_of(key))
    } else {
        value
    }
}

fn set(root: &Path, before: &Settings, after: &Settings) -> Result<()> {
    let mut changes = Changes::new("native set");
    for (key, _) in KEYS
        .iter()
        .filter(|(key, _)| before.value(key) != after.value(key))
    {
        changes.push(
            "set",
            *key,
            format!("{}, was {}", in_words(after, key), in_words(before, key)),
        );
    }
    if changes.list.is_empty() {
        say!("olang.toml has these settings already");
    } else if !ctx().dry_run {
        after.save(root).map_err(|e| fail(e, "otc native show"))?;
    }
    changes.finish(serde_json::json!({ "settings": after }));
    Ok(())
}
