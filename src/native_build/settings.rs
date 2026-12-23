//! `[native]` in olang.toml: how `olang build --native` builds a project.
//!
//! ```toml
//! [native]
//! targets = ["macos-arm64"]              # the machines it is built for
//! capabilities = ["files_read", "time"]  # all it may reach
//! recordings = ["bench/session.olt"]     # runs to tune it by
//! required = true                        # a library that only works compiled
//!
//! [native.dev]                           # olang build --native --dev
//! opt = 0
//!
//! [native.release]                       # olang build --native
//! opt = 3
//! cpu = "native"
//! ```
//!
//! Everything has a default, so a project needs no such section. A key or a
//! value it does not know is refused, never ignored: a misspelled
//! `capabilities` must not let a program reach everything.

use std::path::Path;

use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, TableLike};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// None: the machine that builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<String>>,
    /// None: the build checks nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recordings: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<Profile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<Profile>,
}

/// How the C compiler is run. What is not set has the default of the
/// profile it is in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opt: Option<Opt>,
    /// `any`, or `native`: for the building machine's processor, so the
    /// program may not run on an older one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    /// Whether debug information is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<bool>,
}

/// How hard the C compiler optimizes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged, expecting = "opt is 0 to 3, \"s\" or \"z\"")]
pub enum Opt {
    /// 0 to 3, from the fastest build to the fastest program.
    Level(u8),
    /// For a small program.
    Size(Size),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    S,
    Z,
}

impl std::fmt::Display for Opt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Opt::Level(level) => write!(f, "{level}"),
            Opt::Size(Size::S) => f.write_str("s"),
            Opt::Size(Size::Z) => f.write_str("z"),
        }
    }
}

impl std::str::FromStr for Opt {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "s" => Ok(Opt::Size(Size::S)),
            "z" => Ok(Opt::Size(Size::Z)),
            _ => match value.parse() {
                Ok(level @ 0..=3) => Ok(Opt::Level(level)),
                _ => Err(format!("opt is 0 to 3, s or z, and not `{value}`")),
            },
        }
    }
}

/// The machines olang has native builds for.
pub const TARGETS: &[&str] = &["linux-arm64", "linux-x64", "macos-arm64", "macos-x64"];

/// What a program can reach, by the names `OUT.capabilities.json` has.
pub const CAPABILITIES: &[&str] = &[
    "network",
    "files_read",
    "files_write",
    "processes",
    "environment",
    "database",
    "clipboard",
    "windows",
    "devices",
    "time",
    "randomness",
];

/// Every key `set` takes, and what it is.
pub const KEYS: &[(&str, &str)] = &[
    ("targets", "the machines it is built for"),
    ("capabilities", "all that the program may reach"),
    ("recordings", "recorded runs (.olt) to tune it by"),
    ("required", "true for a library that only works compiled"),
    ("dev.opt", "0 to 3, s or z (small), for --dev"),
    ("dev.cpu", "any or native, for --dev"),
    ("dev.debug", "true or false, for --dev"),
    ("release.opt", "0 to 3, s or z (small)"),
    ("release.cpu", "any or native"),
    ("release.debug", "true or false"),
];

const SECTION: &str = "native";

impl Settings {
    /// The settings of the project in `dir`; the defaults without a
    /// manifest or a section.
    pub fn load(dir: &Path) -> Result<Settings, String> {
        let path = dir.join("olang.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                Self::of_manifest(&text).map_err(|why| format!("{}: {why}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Those of a manifest's text.
    pub fn of_manifest(text: &str) -> Result<Settings, String> {
        let manifest: toml::Table = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let Some(section) = manifest.get(SECTION) else {
            return Ok(Settings::default());
        };
        let settings: Settings = section
            .clone()
            .try_into()
            .map_err(|e: toml::de::Error| format!("[native]: {}", e.message()))?;
        settings.check()?;
        Ok(settings)
    }

    /// Those of `otc native show --format json`.
    pub fn of_json(text: &str) -> Result<Settings, String> {
        let settings: Settings = serde_json::from_str(text).map_err(|e| e.to_string())?;
        settings.check()?;
        Ok(settings)
    }

    /// What is wrong with a manifest's section, as `olang check` warns.
    pub fn problem(text: &str) -> Option<String> {
        toml::from_str::<toml::Table>(text).ok()?;
        Self::of_manifest(text).err()
    }

    /// The compiler's options for a build on this machine. `opt` is the
    /// command line's, and wins. Err when it may not be built here.
    pub fn build_args(&self, dev: bool, opt: Option<Opt>) -> Result<Vec<String>, String> {
        let here = super::target();
        if let Some(targets) = self
            .targets
            .as_ref()
            .filter(|targets| !targets.contains(&here))
        {
            return Err(format!(
                "olang.toml builds this for {}, and this machine is {here}. A native build is made on a machine it is for.",
                targets.join(", ")
            ));
        }
        let profile = self.profile(dev);
        let mut args = vec![format!(
            "-O{}",
            opt.or(profile.opt).unwrap_or(Opt::Level(2))
        )];
        if profile.cpu.as_deref() == Some("native") {
            args.push("--native-cpu".into());
        }
        if profile.debug == Some(false) {
            args.push("-g0".into());
        }
        if self.capabilities.is_some() {
            args.extend(["--allow".into(), self.value("capabilities")]);
        }
        Ok(args)
    }

    fn check(&self) -> Result<(), String> {
        let known = |key: &str, values: &Option<Vec<String>>, known: &[&str]| match values
            .iter()
            .flatten()
            .find(|v| !known.contains(&v.as_str()))
        {
            Some(v) => Err(format!(
                "{key} has `{v}`, which is not one of {}",
                known.join(", ")
            )),
            None => Ok(()),
        };
        known("targets", &self.targets, TARGETS)?;
        known("capabilities", &self.capabilities, CAPABILITIES)?;
        if self.targets.as_ref().is_some_and(Vec::is_empty) {
            return Err("targets is empty, so there is nothing to build for".into());
        }
        if let Some(path) = self
            .recordings
            .iter()
            .flatten()
            .find(|r| Path::new(r).extension().is_none_or(|x| x != "olt"))
        {
            return Err(format!(
                "recordings has `{path}`, which is not a recording (`olang record` writes .olt files)"
            ));
        }
        for (name, profile) in [("dev", &self.dev), ("release", &self.release)] {
            let Some(profile) = profile else { continue };
            if let Some(Opt::Level(opt @ 4..)) = profile.opt {
                return Err(format!("{name}.opt is {opt}, and it is 0 to 3, s or z"));
            }
            if let Some(cpu) = profile
                .cpu
                .as_ref()
                .filter(|cpu| *cpu != "any" && *cpu != "native")
            {
                return Err(format!(
                    "{name}.cpu is `{cpu}`, and it is `any` or `native`"
                ));
            }
        }
        Ok(())
    }

    /// The profile a build uses, with its defaults filled in.
    pub fn profile(&self, dev: bool) -> Profile {
        let (set, opt) = if dev {
            (&self.dev, Opt::Level(0))
        } else {
            (&self.release, Opt::Level(2))
        };
        let set = set.clone().unwrap_or_default();
        Profile {
            opt: set.opt.or(Some(opt)),
            cpu: set.cpu.or_else(|| Some("any".into())),
            debug: set.debug.or(Some(true)),
        }
    }

    /// These with `key` as `value` says: lists with commas between their
    /// items. An empty `value` goes back to the default.
    pub fn with(&self, key: &str, value: &str) -> Result<Settings, String> {
        if !KEYS.iter().any(|(k, _)| *k == key) {
            let keys: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
            return Err(format!(
                "there is no native setting `{key}`; there are {}",
                keys.join(", ")
            ));
        }
        let mut settings = self.clone();
        let list = || {
            (!value.is_empty()).then(|| value.split(',').map(|v| v.trim().to_string()).collect())
        };
        let truth = || match value {
            "" => Ok(None),
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            other => Err(format!("{key} is true or false, not `{other}`")),
        };
        match key {
            "targets" => settings.targets = list(),
            // none is a policy of its own: the program may reach nothing
            "capabilities" if value == "none" => settings.capabilities = Some(Vec::new()),
            "capabilities" => settings.capabilities = list(),
            "recordings" if value == "none" => settings.recordings = None,
            "recordings" => settings.recordings = list(),
            "required" => settings.required = truth()?,
            _ => {
                let (profile, key) = key.split_once('.').expect("the other keys are a profile's");
                let profile = if profile == "dev" {
                    &mut settings.dev
                } else {
                    &mut settings.release
                };
                let set = profile.get_or_insert_with(Profile::default);
                match key {
                    "opt" if value.is_empty() => set.opt = None,
                    "opt" => set.opt = Some(value.parse()?),
                    "cpu" => set.cpu = (!value.is_empty()).then(|| value.to_string()),
                    _ => set.debug = truth()?,
                }
                if *set == Profile::default() {
                    *profile = None;
                }
            }
        }
        settings.check()?;
        Ok(settings)
    }

    /// What `with` takes to make `key` as it is here; empty for a default.
    pub fn value(&self, key: &str) -> String {
        let list = |values: &Option<Vec<String>>| {
            values.as_ref().map(|v| {
                if v.is_empty() {
                    "none".into()
                } else {
                    v.join(",")
                }
            })
        };
        let (profile, rest) = match key.split_once('.') {
            Some(("dev", rest)) => (self.dev.clone(), rest),
            Some((_, rest)) => (self.release.clone(), rest),
            None => (None, key),
        };
        let profile = profile.unwrap_or_default();
        let value = match rest {
            "targets" => list(&self.targets),
            "capabilities" => list(&self.capabilities),
            "recordings" => list(&self.recordings),
            "required" => self.required.map(|v| v.to_string()),
            "opt" => profile.opt.map(|v| v.to_string()),
            "cpu" => profile.cpu,
            _ => profile.debug.map(|v| v.to_string()),
        };
        value.unwrap_or_default()
    }

    /// What `key` is when nothing sets it.
    pub fn default_of(&self, key: &str) -> &'static str {
        match key {
            "targets" => "this machine",
            "capabilities" => "anything",
            "recordings" => "none",
            "required" => "false",
            "dev.opt" => "0",
            "release.opt" => "2",
            "dev.cpu" | "release.cpu" => "any",
            _ => "true",
        }
    }

    /// Make these the settings of the project in `dir`. Only what differs
    /// is written: the file's comments, its order and its other sections
    /// stay as they were.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        self.check()?;
        let path = dir.join("olang.toml");
        let at = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let text = std::fs::read_to_string(&path).map_err(|e| at(&e))?;
        let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| at(&e))?;
        let wanted = toml_edit::ser::to_document(self).map_err(|e| at(&e))?;
        if wanted.is_empty() {
            doc.remove(SECTION);
        } else {
            let section = doc
                .entry(SECTION)
                .or_insert_with(|| Item::Table(Table::new()));
            let section = section
                .as_table_like_mut()
                .ok_or_else(|| at(&"[native] is not a table"))?;
            make_like(section, wanted.as_table());
        }
        std::fs::write(&path, doc.to_string()).map_err(|e| at(&e))
    }
}

/// Give `has` the keys and values of `wanted`, touching only those that
/// differ.
fn make_like(has: &mut dyn TableLike, wanted: &dyn TableLike) {
    let gone: Vec<String> = has
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !wanted.contains_key(k))
        .collect();
    for key in gone {
        has.remove(&key);
    }
    for (key, value) in wanted.iter() {
        if let Some(values) = value.as_table_like() {
            if has.get(key).is_none_or(|h| !h.is_table_like()) {
                has.insert(key, Item::Table(Table::new()));
            }
            make_like(
                has.get_mut(key)
                    .and_then(Item::as_table_like_mut)
                    .expect("a table is there"),
                values,
            );
        } else if has.get(key).is_none_or(|h| plain(h) != plain(value)) {
            has.insert(key, value.clone());
        }
    }
}

/// A value as written, without its spaces and comments.
fn plain(value: &Item) -> String {
    value
        .as_value()
        .map(|v| toml_value(v).to_string())
        .unwrap_or_default()
}

fn toml_value(value: &toml_edit::Value) -> toml_edit::Value {
    match value.as_array() {
        Some(items) => toml_edit::Value::Array(items.iter().map(toml_value).collect()),
        None => value.clone().decorated("", ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "# my app\n[package]\nname = \"p\"\nversion = \"0.1.0\" # first\n";

    #[test]
    fn what_is_not_known_is_refused_with_the_reason() {
        for (section, why) in [
            ("[native]\ncapabilites = []", "capabilites"),
            (
                "[native]\ncapabilities = [\"files\"]",
                "`files`, which is not one of network",
            ),
            ("[native]\ntargets = [\"windows-x64\"]", "`windows-x64`"),
            ("[native]\ntargets = []", "nothing to build for"),
            ("[native]\nrecordings = [\"a.json\"]", "not a recording"),
            ("[native.dev]\nopt = 4", "dev.opt is 4"),
            ("[native.dev]\nopt = \"fast\"", "0 to 3, \"s\" or \"z\""),
            ("[native.release]\ncpu = \"m4\"", "`any` or `native`"),
        ] {
            let error = Settings::of_manifest(&format!("{HEAD}{section}\n")).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        assert_eq!(Settings::of_manifest(HEAD), Ok(Settings::default()));
        assert!(
            Settings::default()
                .with("release.speed", "9")
                .unwrap_err()
                .contains("release.opt")
        );
        assert!(Settings::default().with("release.opt", "fast").is_err());
    }

    #[test]
    fn settings_go_through_json_and_the_file_and_leave_the_rest_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("olang.toml");
        // this machine's target, which build_args requires
        let here = super::super::target();
        let before = format!(
            "{HEAD}\n[native]\ntargets = [ \"{here}\" ] # for now\n\n[bundle]\nname = \"P\"\n"
        );
        std::fs::write(&path, &before).unwrap();
        let settings = Settings::load(dir.path()).unwrap();
        let settings = settings
            .with("release.opt", "3")
            .unwrap()
            .with("capabilities", "time, files_read")
            .unwrap();
        settings.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), settings);
        assert_eq!(
            Settings::of_json(&serde_json::to_string(&settings).unwrap()),
            Ok(settings.clone())
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let targets_line = format!("targets = [ \"{here}\" ] # for now");
        for kept in [
            "# my app",
            "# first",
            targets_line.as_str(),
            "[bundle]\nname = \"P\"",
        ] {
            assert!(text.contains(kept), "{text}");
        }
        let small = settings.with("release.opt", "s").unwrap();
        small.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), small);
        assert_eq!(small.build_args(false, None).unwrap()[0], "-Os");
        assert_eq!(small.build_args(false, "1".parse().ok()).unwrap()[0], "-O1");
        let settings = settings
            .with("release.opt", "")
            .unwrap()
            .with("capabilities", "")
            .unwrap();
        settings.save(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        settings
            .with("targets", "")
            .unwrap()
            .save(dir.path())
            .unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("native"));
    }
}
