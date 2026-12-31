//! Linking a binary: with which linker, whether the last link still
//! stands, and moving its debug information into a file of its own.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use crate::{profile, times};

/// One link: what `cc` is given besides the output and the choice of
/// linker.
pub(crate) struct Link<'a> {
    pub cc: &'a str,
    pub args: Vec<OsString>,
    /// Leave symbols and debug information in the binary.
    pub keep_symbols: bool,
    /// The build cache, when it is on: where the record of this output's
    /// last link is kept (`Record`). Objects in it are named by what they
    /// hold.
    pub cache: Option<&'a Path>,
    /// What `cc --version` says.
    pub compiler: &'a str,
    /// Link with the C compiler's own linker.
    pub own_linker: bool,
    /// Put the sampler's table of olang functions in the binary.
    pub profile: Option<&'a profile::Program>,
}

/// `path` with `suffix` after its whole name.
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

impl Link<'_> {
    /// Make `out`, with its debug information beside it, unless the last
    /// link of it was this one and everything it read and wrote is as it
    /// was.
    pub(crate) fn run(&self, out: &Path) -> Result<(), String> {
        let choice = choose_linker(self.own_linker);
        let record = self
            .cache
            .and_then(|cache| Record::new(cache, out, self, &choice));
        if let Some(record) = &record {
            let _phase = times::phase("is the last link still good");
            if record.stands(out) {
                return Ok(());
            }
            // gone before anything is written: a build stopped from here on
            // leaves no record, and the next one links
            record.forget()?;
        }
        // on macOS the debug information is read from the objects and named
        // after the binary, so it is linked in place there
        if cfg!(target_os = "macos") {
            {
                let _phase = times::phase("link");
                match self.profile {
                    Some(program) => self.link_macos_with_table(program, out)?,
                    None => self.link_with(&[], out)?,
                }
            }
            if !self.keep_symbols {
                let _phase = times::phase("split off the debug information");
                if let Err(e) = split_macos(out) {
                    eprintln!(
                        "warning: {} keeps its debug information: {e}",
                        out.display()
                    );
                }
            }
            return Ok(());
        }
        // linked under a name of this build's own and moved into place
        // whole, so a build stopped half way leaves the last binary
        remove_abandoned(out);
        let mine = format!(".{}.part", std::process::id());
        let linked = with_suffix(out, &mine);
        let files = record
            .as_ref()
            .map(|_| with_suffix(out, &format!("{mine}.files")));
        let made = self.link_to(out, &linked, files.as_deref(), &choice, record.as_ref());
        let _ = std::fs::remove_file(&linked);
        if let Some(files) = files {
            let _ = std::fs::remove_file(files);
        }
        made
    }

    fn link_to(
        &self,
        out: &Path,
        linked: &Path,
        files: Option<&Path>,
        choice: &Linker,
        record: Option<&Record>,
    ) -> Result<(), String> {
        let started = SystemTime::now();
        let recorded = {
            let _phase = times::phase("link");
            let mut flags = choice.flags.clone();
            flags.extend(files.map(|f| joined("-Wl,--dependency-file=", f)));
            if flags.is_empty() {
                self.link_with(&[], linked)?;
                false
            } else if self.try_link_with(&flags, linked) {
                true
            } else {
                // a linker that does not take this link or these flags: the
                // compiler's own, whose errors are then the ones to show
                self.link_with(&[], linked)?;
                if !choice.flags.is_empty() {
                    eprintln!(
                        "note: {} could not link this program; linked with the C compiler's own linker (OLANG_AOT_LINKER=cc always does)",
                        choice.name
                    );
                }
                false
            }
        };
        let debug = with_suffix(out, ".debug");
        let mut split = false;
        if let Some(program) = self.profile {
            let _phase = times::phase("the profiler's table");
            let table = with_suffix(linked, ".profile");
            let added = profile::table(linked, program)
                .and_then(|bytes| {
                    std::fs::write(&table, bytes).map_err(|e| format!("{}: {e}", table.display()))
                })
                .and_then(|()| add_section(linked, profile::SECTION, &table));
            let _ = std::fs::remove_file(&table);
            added.map_err(|e| format!("no table of olang functions for --profile: {e}"))?;
        }
        if !self.keep_symbols {
            let _phase = times::phase("split off the debug information");
            match split_linux(linked, &debug) {
                Ok(()) => split = true,
                Err(e) => eprintln!(
                    "warning: {} keeps its debug information: {e}",
                    out.display()
                ),
            }
        }
        // what was written is noted before it is in place: if another build
        // of the same output replaces it, the note is of neither
        let written = identity(linked).zip(if split {
            identity(&debug)
        } else {
            Some(String::new())
        });
        std::fs::rename(linked, out).map_err(|e| format!("{}: {e}", out.display()))?;
        if recorded && let (Some(record), Some(files), Some(written)) = (record, files, written) {
            record.keep(files, written, started);
        }
        Ok(())
    }

    /// Link on macOS with the profiler's table, which is made from the
    /// linked program's debug information: once with a section that stands
    /// for it, and once more with the table. The section is in a segment of
    /// its own after the code, so the code stays where it was.
    fn link_macos_with_table(&self, program: &profile::Program, out: &Path) -> Result<(), String> {
        let table = with_suffix(out, ".profile-table");
        let dsym = with_suffix(out, ".profile.dSYM");
        let flag = [joined("-Wl,-sectcreate,__OLPROF,__table,", &table)];
        let steps = || -> Result<(), String> {
            let write = |bytes: &[u8]| {
                std::fs::write(&table, bytes).map_err(|e| format!("{}: {e}", table.display()))
            };
            write(&[0; 64])?;
            self.link_with(&flag, out)?;
            let before = profile::code_place(out)?;
            run(
                "dsymutil",
                &[out.as_os_str(), "-o".as_ref(), dsym.as_os_str()],
            )?;
            let debug = dsym
                .join("Contents/Resources/DWARF")
                .join(out.file_name().ok_or("the output has no name")?);
            write(&profile::table(&debug, program)?)?;
            self.link_with(&flag, out)?;
            if profile::code_place(out)? != before {
                return Err("the linker moved the code when the profiler's table went in".into());
            }
            Ok(())
        };
        let linked = steps();
        let _ = std::fs::remove_file(&table);
        let _ = std::fs::remove_dir_all(&dsym);
        linked
    }

    fn command(&self, flags: &[OsString], out: &Path) -> Command {
        let mut cmd = Command::new(self.cc);
        if cfg!(target_os = "macos") {
            // Apple's linker notes when each object was written, which is
            // when the cache last used it, and the binary's UUID is made
            // of that too. Without the times the same objects always make
            // the same binary.
            cmd.env("ZERO_AR_DATE", "1");
        }
        cmd.args(crate::macos_minimum_flag());
        cmd.args(flags).arg("-o").arg(out).args(&self.args);
        cmd
    }

    fn try_link_with(&self, flags: &[OsString], out: &Path) -> bool {
        let Ok(done) = self.command(flags, out).output() else {
            return false;
        };
        if done.status.success() {
            // its warnings
            eprint!("{}", String::from_utf8_lossy(&done.stderr));
        }
        done.status.success()
    }

    fn link_with(&self, flags: &[OsString], out: &Path) -> Result<(), String> {
        let cc = self.cc;
        let done = self
            .command(flags, out)
            .output()
            .map_err(|e| format!("could not run the C compiler `{cc}`: {e}"))?;
        let said = String::from_utf8_lossy(&done.stderr);
        if !done.status.success() {
            return Err(format!(
                "linking with `{cc}` failed ({})\n{said}",
                done.status
            ));
        }
        eprint!("{said}");
        Ok(())
    }
}

// ------------------------------------------------------------ the linker

/// The linker `cc` is told to use, and how.
struct Linker {
    name: String,
    flags: Vec<OsString>,
    /// Its program, when it is not the compiler's own.
    program: Option<PathBuf>,
}

fn joined(flag: &str, path: &Path) -> OsString {
    let mut s = OsString::from(flag);
    s.push(path);
    s
}

/// The first program called `name` on the PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// Most of a large program's link is the runtime's archive, a gigabyte of
/// it, and lld reads that on every core: an application of 2,300 files takes
/// 1.4 s with lld and 14 s with ld.bfd (18 December 2026). On Linux, lld when it is there
/// (installed, or the one that comes with a Rust toolchain), else mold,
/// else the C compiler's own. `OLANG_AOT_LINKER` names one (`lld`, `mold`,
/// `gold`, `bfd`); `cc` is the compiler's own. Apple's linker is fast
/// already.
fn choose_linker(own_linker: bool) -> Linker {
    let own = || Linker {
        name: "cc".into(),
        flags: Vec::new(),
        program: None,
    };
    if own_linker || !cfg!(target_os = "linux") {
        return own();
    }
    let named = |name: &str, program: Option<PathBuf>| Linker {
        name: name.into(),
        flags: vec![format!("-fuse-ld={name}").into()],
        program,
    };
    let lld = || {
        if let Some(program) = on_path("ld.lld") {
            return Some(named("lld", Some(program)));
        }
        let dir = rust_lld_dir()?;
        let mut lld = named("lld", Some(dir.join("ld.lld")));
        lld.flags.insert(0, joined("-B", &dir));
        Some(lld)
    };
    match std::env::var("OLANG_AOT_LINKER").as_deref() {
        Ok("cc") => own(),
        Ok("lld") => lld().unwrap_or_else(|| named("lld", None)),
        Ok(name) if !name.is_empty() => named(name, on_path(&format!("ld.{name}"))),
        _ => lld()
            .or_else(|| on_path("mold").map(|p| named("mold", Some(p))))
            .unwrap_or_else(own),
    }
}

/// The folder a Rust toolchain keeps lld in under the name `cc` looks for.
/// The stable toolchain's before others, then by name, so the choice is
/// the same in every folder a build runs in.
fn rust_lld_dir() -> Option<PathBuf> {
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".rustup")))?;
    let folders = |dir: PathBuf| -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        all.sort();
        all
    };
    let mut toolchains = folders(rustup.join("toolchains"));
    toolchains.sort_by_key(|t| {
        !t.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("stable-"))
    });
    toolchains
        .into_iter()
        .flat_map(|toolchain| folders(toolchain.join("lib/rustlib")))
        .map(|target| target.join("bin/gcc-ld"))
        .find(|dir| dir.join("ld.lld").is_file())
}

// ------------------------------------------------------ the last link

/// What the last link of an output was made from and what it wrote: the
/// command, every file the linker says it read (the runtime's archive, the
/// C library, its own start files), the linker, and the binary and debug
/// file. A build whose link would be the same, with all of those files as
/// they were, has nothing to link. The objects count by their names, which
/// are hashes of their contents.
struct Record {
    path: PathBuf,
    /// The command and what it depends on that is no file.
    key: String,
    /// The linker and the program that splits the binary.
    tools: Vec<PathBuf>,
    cache: PathBuf,
}

/// Variables `cc` and the linkers read.
const LINK_VARIABLES: &[&str] = &[
    "LIBRARY_PATH",
    "COMPILER_PATH",
    "GCC_EXEC_PREFIX",
    "LD_LIBRARY_PATH",
    "LD_RUN_PATH",
    "LDEMULATION",
    "COLLECT_NO_DEMANGLE",
    "SOURCE_DATE_EPOCH",
    "PATH",
];

/// Changed when records of older compilers are not to be trusted.
const RECORD_VERSION: &str = "olang-aot link 1";

impl Record {
    /// None when the output has no path to know it by.
    fn new(cache: &Path, out: &Path, link: &Link, choice: &Linker) -> Option<Record> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let name = std::path::absolute(out).ok()?;
        let mut key = format!(
            "{RECORD_VERSION}\n{}\n{}\n{}\n",
            link.cc,
            link.compiler.replace('\n', " "),
            link.keep_symbols
        );
        key.push_str(&format!(
            "{:?}\n{:?}\n{:?}\n",
            choice.flags,
            std::env::current_dir().ok()?,
            link.args
        ));
        for variable in LINK_VARIABLES {
            key.push_str(&format!("{variable}={:?}\n", std::env::var_os(variable)));
        }
        let mut tools: Vec<PathBuf> = on_path("objcopy").into_iter().collect();
        match &choice.program {
            Some(program) => tools.push(program.clone()),
            None => tools.extend(on_path("ld")),
        }
        // the toolchain's `ld.lld` only starts the linker two folders up
        tools.extend(
            choice
                .program
                .as_ref()
                .and_then(|p| Some(p.parent()?.parent()?.join("rust-lld")))
                .filter(|p| p.is_file()),
        );
        Some(Record {
            path: cache.join("links").join(format!(
                "{:016x}",
                crate::fnv64(name.as_os_str().as_encoded_bytes())
            )),
            key,
            tools,
            cache: cache.to_path_buf(),
        })
    }

    /// Whether the last link was this one and nothing it read or wrote
    /// has changed since.
    fn stands(&self, out: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return false;
        };
        let Some(rest) = text.strip_prefix(&self.key) else {
            return false;
        };
        let mut lines = rest.lines();
        let (Some(binary), Some(debug)) = (lines.next(), lines.next()) else {
            return false;
        };
        if written_identity(out).as_deref() != Some(binary)
            || !(debug.is_empty()
                || written_identity(&with_suffix(out, ".debug")).as_deref() == Some(debug))
        {
            return false;
        }
        // the last line says the record is whole
        let mut whole = false;
        for line in lines {
            if line == "end" {
                whole = true;
            } else if !line
                .split_once('\t')
                .is_some_and(|(id, path)| read_identity(Path::new(path)).as_deref() == Some(id))
            {
                return false;
            }
        }
        whole
    }

    fn forget(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", self.path.display()))
            }
            _ => Ok(()),
        }
    }

    /// Note a link begun at `started`: `files` is the linker's own list of
    /// what it read. A record that cannot be written only costs the next
    /// build a link.
    fn keep(&self, files: &Path, (binary, debug): (String, String), started: SystemTime) {
        let Some(read) = std::fs::read_to_string(files)
            .ok()
            .and_then(|list| files_read(&list))
        else {
            return;
        };
        let mut text = format!("{}{binary}\n{debug}\n", self.key);
        for path in read.iter().chain(&self.tools) {
            if path.starts_with(&self.cache) {
                continue;
            }
            // a file written while the linker ran may not be the one it read
            let Some(id) = read_identity(path).filter(|_| unchanged_since(path, started)) else {
                return;
            };
            text.push_str(&format!("{id}\t{}\n", path.display()));
        }
        text.push_str("end\n");
        let partial = with_suffix(&self.path, &format!(".{}.part", std::process::id()));
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&partial, text)
            .and_then(|()| std::fs::rename(&partial, &self.path))
            .is_err()
        {
            let _ = std::fs::remove_file(&partial);
        }
    }
}

/// The files in a linker's dependency file, its first rule's: `out: a b \`.
/// Each is also the target of an empty rule, after it. None when there is
/// no telling.
fn files_read(list: &str) -> Option<Vec<PathBuf>> {
    let rule = list.replace("\\\n", " ");
    let (_, files) = rule.lines().next()?.split_once(": ")?;
    let mut paths = Vec::new();
    let mut path = String::new();
    let mut escaped = false;
    for c in files.chars().chain([' ']) {
        match c {
            '\\' if !escaped => escaped = true,
            ' ' if !escaped => {
                if !path.is_empty() {
                    paths.push(PathBuf::from(std::mem::take(&mut path)));
                }
            }
            _ => {
                if escaped && c != ' ' && c != '#' && c != '\\' {
                    path.push('\\');
                }
                path.push(c);
                escaped = false;
            }
        }
    }
    (!paths.is_empty()).then_some(paths)
}

#[cfg(unix)]
fn metadata_of(path: &Path, changed: bool) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    let mut id = format!(
        "{}:{}:{}:{}.{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec()
    );
    if changed {
        id.push_str(&format!(":{}.{}", m.ctime(), m.ctime_nsec()));
    }
    Some(id)
}

#[cfg(not(unix))]
fn metadata_of(_path: &Path, _changed: bool) -> Option<String> {
    None
}

/// A file the link read. The time its inode changed is in it, which no
/// copy or `touch` sets back.
pub(crate) fn read_identity(path: &Path) -> Option<String> {
    metadata_of(path, true)
}

/// Whether a file was last changed before `time`. The kernel's clock for
/// files is a few milliseconds behind, so a change just before it counts
/// as one after.
#[cfg(unix)]
fn unchanged_since(path: &Path, time: SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt;
    use std::time::Duration;
    const CLOCK_STEP: Duration = Duration::from_millis(10);
    let Ok(time) = time.duration_since(SystemTime::UNIX_EPOCH) else {
        return false;
    };
    std::fs::metadata(path).is_ok_and(|m| {
        let changed = Duration::new(m.ctime().max(0) as u64, m.ctime_nsec() as u32);
        changed + CLOCK_STEP < time
    })
}

#[cfg(not(unix))]
fn unchanged_since(_path: &Path, _time: SystemTime) -> bool {
    false
}

/// Remove what builds of `out` that were stopped left beside it
/// (`OUT.<process>.part...`, as large as the binary). A build still
/// running keeps its own.
fn remove_abandoned(out: &Path) {
    let Some(name) = out.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let dir = out
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let left = entry.file_name();
        let process = left
            .to_str()
            .and_then(|l| l.strip_prefix(name)?.strip_prefix('.')?.split_once(".part"))
            .and_then(|(process, _)| process.parse::<u32>().ok());
        if process.is_some_and(|p| !Path::new(&format!("/proc/{p}")).exists()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// A file the link wrote, before or after it is renamed into place (which
/// changes the inode's time).
fn written_identity(path: &Path) -> Option<String> {
    metadata_of(path, false)
}

fn identity(path: &Path) -> Option<String> {
    written_identity(path)
}

// ------------------------------------------------- debug information

fn run(program: &str, args: &[&OsStr]) -> Result<(), String> {
    match Command::new(program).args(args).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("`{program}` failed ({status})")),
        Err(e) => Err(format!("could not run `{program}`: {e}")),
    }
}

/// `run` for a program that reports what it did on standard error also
/// when all is well: what it says is shown only if it fails.
fn run_quietly(program: &str, args: &[&OsStr]) -> Result<(), String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("could not run `{program}`: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "`{program}` failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

/// Put `contents` in an ELF file as a section that is not loaded.
fn add_section(binary: &Path, name: &str, contents: &Path) -> Result<(), String> {
    run(
        "objcopy",
        &[
            "--add-section".as_ref(),
            &joined(&format!("{name}="), contents),
            "--set-section-flags".as_ref(),
            format!("{name}=contents,readonly").as_ref(),
            binary.as_os_str(),
        ],
    )
}

/// Move a linked binary's symbols and debug information to `OUT.dSYM`.
/// They are most of a binary's size, and only a debugger, a profiler or a
/// crash report needs them; `atos -o OUT.dSYM` turns a report's addresses
/// back into names and lines. A step that fails leaves the binary whole.
fn split_macos(out: &Path) -> Result<(), String> {
    let stripped = with_suffix(out, ".stripped");
    let steps = || -> Result<(), String> {
        let dsym = with_suffix(out, ".dSYM");
        let _ = std::fs::remove_dir_all(&dsym);
        run(
            "dsymutil",
            &[out.as_os_str(), "-o".as_ref(), dsym.as_os_str()],
        )?;
        run(
            "strip",
            &[
                "-S".as_ref(),
                "-x".as_ref(),
                "-o".as_ref(),
                stripped.as_os_str(),
                out.as_os_str(),
            ],
        )?;
        // stripping changes the pages the ad-hoc signature covers, and
        // Apple silicon runs no unsigned binary
        run_quietly(
            "codesign",
            &[
                "-f".as_ref(),
                "-s".as_ref(),
                "-".as_ref(),
                stripped.as_os_str(),
            ],
        )?;
        std::fs::rename(&stripped, out).map_err(|e| format!("{}: {e}", out.display()))
    };
    let result = steps();
    if result.is_err() {
        let _ = std::fs::remove_file(&stripped);
    }
    result
}

/// Move the symbols and debug information of `linked` to `debug`
/// (`OUT.debug`): a debugger and Rust's backtraces find it by the name and
/// checksum in the binary's `.gnu_debuglink`, and `addr2line -e OUT.debug`
/// names functions and lines. `linked` is replaced by the stripped binary;
/// a step that fails leaves it whole.
///
/// The two files are written side by side: the stripped binary gets its
/// link with no checksum yet, and the checksum is put in once the debug
/// file is there. (`objcopy --add-gnu-debuglink` would write the whole
/// binary once more.)
fn split_linux(linked: &Path, debug: &Path) -> Result<(), String> {
    let stripped = with_suffix(linked, ".stripped");
    let only_debug = with_suffix(linked, ".debug");
    let section = with_suffix(linked, ".debuglink");
    let name = debug
        .file_name()
        .ok_or("the output has no name")?
        .as_encoded_bytes();
    // the name, zeros up to a multiple of four, and the checksum
    let mut link = name.to_vec();
    link.resize((name.len() + 1).next_multiple_of(4), 0);
    let checksum_at = link.len();
    link.extend([0; 4]);
    let steps = || -> Result<(), String> {
        std::fs::write(&section, &link).map_err(|e| format!("{}: {e}", section.display()))?;
        std::thread::scope(|scope| {
            let strip = scope.spawn(|| {
                run(
                    "objcopy",
                    &[
                        "--strip-all".as_ref(),
                        "--remove-section=.gnu_debuglink".as_ref(),
                        "--add-section".as_ref(),
                        &joined(".gnu_debuglink=", &section),
                        "--set-section-flags".as_ref(),
                        ".gnu_debuglink=contents,readonly".as_ref(),
                        linked.as_os_str(),
                        stripped.as_os_str(),
                    ],
                )
            });
            run(
                "objcopy",
                &[
                    "--only-keep-debug".as_ref(),
                    linked.as_os_str(),
                    only_debug.as_os_str(),
                ],
            )?;
            let checksum = file_crc32(&only_debug)?;
            strip.join().map_err(|_| "the strip stopped")??;
            let at = section_offset(&stripped, ".gnu_debuglink", link.len() as u64)
                .ok_or("the stripped binary has no .gnu_debuglink")?;
            write_at(&stripped, at + checksum_at as u64, &checksum.to_le_bytes())
        })?;
        std::fs::rename(&only_debug, debug).map_err(|e| format!("{}: {e}", debug.display()))?;
        std::fs::rename(&stripped, linked).map_err(|e| format!("{}: {e}", linked.display()))
    };
    let result = steps();
    for made in [&stripped, &only_debug, &section] {
        let _ = std::fs::remove_file(made);
    }
    result
}

fn write_at(path: &Path, at: u64, bytes: &[u8]) -> Result<(), String> {
    use std::io::{Seek, SeekFrom, Write};
    let write = || {
        let mut file = std::fs::File::options().write(true).open(path)?;
        file.seek(SeekFrom::Start(at))?;
        file.write_all(bytes)
    };
    write().map_err(|e: std::io::Error| format!("{}: {e}", path.display()))
}

/// Where section `name`, `size` bytes long, is in a 64-bit little-endian
/// ELF file (every Linux olang runs on).
fn section_offset(path: &Path, name: &str, size: u64) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut read = |at: u64, len: usize| -> Option<Vec<u8>> {
        let mut bytes = vec![0; len];
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    let number = |bytes: &[u8], at: usize, len: usize| -> u64 {
        bytes[at..at + len]
            .iter()
            .rev()
            .fold(0, |n, b| n << 8 | *b as u64)
    };
    const HEADER: usize = 64;
    let header = read(0, HEADER)?;
    if !header.starts_with(b"\x7fELF\x02\x01") || number(&header, 0x3a, 2) != HEADER as u64 {
        return None;
    }
    let count = number(&header, 0x3c, 2) as usize;
    let sections = read(number(&header, 0x28, 8), count * HEADER)?;
    let section = |k: usize| sections.get(k * HEADER..(k + 1) * HEADER);
    let names = section(number(&header, 0x3e, 2) as usize)?;
    let names = read(number(names, 0x18, 8), number(names, 0x20, 8) as usize)?;
    (0..count).filter_map(section).find_map(|s| {
        let called = names
            .get(number(s, 0, 4) as usize..)?
            .strip_prefix(name.as_bytes())?;
        (called.first() == Some(&0) && number(s, 0x20, 8) == size).then(|| number(s, 0x18, 8))
    })
}

/// The checksum a debug link holds: CRC-32 as zlib computes it, eight
/// bytes a step.
fn file_crc32(path: &Path) -> Result<u32, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let tables = crc32_tables();
    let mut crc = !0u32;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(!crc),
            Ok(n) => crc = crc32_update(&tables, crc, &buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

fn crc32_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0u32; 256]; 8];
    for (i, entry) in tables[0].iter_mut().enumerate() {
        *entry = (0..8).fold(i as u32, |c, _| {
            if c & 1 == 1 {
                c >> 1 ^ 0xedb8_8320
            } else {
                c >> 1
            }
        });
    }
    for i in 0..256 {
        for k in 1..8 {
            let before = tables[k - 1][i];
            tables[k][i] = before >> 8 ^ tables[0][(before & 0xff) as usize];
        }
    }
    tables
}

fn crc32_update(tables: &[[u32; 256]; 8], mut crc: u32, bytes: &[u8]) -> u32 {
    let (eights, rest) = bytes.as_chunks::<8>();
    for eight in eights {
        let word = u64::from_le_bytes(*eight) ^ crc as u64;
        crc = (0..8).fold(0, |c, k| {
            c ^ tables[7 - k][(word >> (8 * k) & 0xff) as usize]
        });
    }
    rest.iter().fold(crc, |c, b| {
        c >> 8 ^ tables[0][((c ^ *b as u32) & 0xff) as usize]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_zlibs() {
        let crc = |bytes: &[u8]| !crc32_update(&crc32_tables(), !0, bytes);
        assert_eq!(crc(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc(b""), 0);
    }

    #[test]
    fn a_dependency_file_is_read() {
        let list = "out/my\\ prog: \\\n  /usr/lib/crt1.o \\\n  /a\\ b/x.a \\\n  c.o\n\n/usr/lib/crt1.o:\n\nc.o:\n";
        let want: Vec<PathBuf> = ["/usr/lib/crt1.o", "/a b/x.a", "c.o"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(files_read(list), Some(want));
        assert_eq!(files_read(""), None);
    }
}
