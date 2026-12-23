//! The C compiler a native build uses: which one, whether it can build a
//! program, and what to install when it cannot. A person who has none, or
//! half of one, reads what to do rather than the C compiler's own errors.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A C compiler that is there. `probe` says whether it works.
#[derive(Debug, Clone, PartialEq)]
pub struct CCompiler {
    /// As it is called: `$CC`'s value, or `cc`.
    pub name: String,
    /// The program itself.
    pub path: PathBuf,
}

/// Looked for in this order when nothing names one.
const NAMES: &[&str] = &["cc", "clang", "gcc"];

/// The C compiler to use: `chosen`, else `$CC`, else the first of `NAMES`
/// on the PATH. `Err` says what to install.
pub fn find(chosen: Option<&str>) -> Result<CCompiler, String> {
    let named = chosen
        .map(String::from)
        .or_else(|| std::env::var("CC").ok())
        .filter(|name| !name.is_empty());
    let found = |name: &str| {
        program(name).map(|path| CCompiler {
            name: name.into(),
            path,
        })
    };
    let compiler = match &named {
        Some(name) => found(name).ok_or_else(|| {
            format!("CC names the C compiler `{name}`, and there is no such program.\nSet CC to a C compiler that is installed, or unset it.")
        })?,
        None => NAMES
            .iter()
            .find_map(|name| found(name))
            .ok_or_else(|| format!("a native build needs a C compiler, and none was found.\n{}", how_to_install()))?,
    };
    // Apple's /usr/bin/cc is there without the tools it stands for, and
    // running it then opens a window that offers to install them
    if cfg!(target_os = "macos") && compiler.path.starts_with("/usr/bin") && !developer_tools() {
        return Err(format!(
            "a native build needs a C compiler, and Apple's is not installed.\n{}",
            how_to_install()
        ));
    }
    Ok(compiler)
}

/// The program `name` runs: on the PATH, or the file it names.
fn program(name: &str) -> Option<PathBuf> {
    if name.contains('/') || name.contains(std::path::MAIN_SEPARATOR) {
        return Some(PathBuf::from(name)).filter(|path| runs(path));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| runs(path))
}

#[cfg(unix)]
fn runs(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(path: &Path) -> bool {
    path.is_file()
}

fn developer_tools() -> bool {
    Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Uses the C library's headers and the maths library, as every native
/// program does.
const SMALL_PROGRAM: &str = "#include <stdio.h>\n#include <math.h>\nint main(int n, char **a) { (void)a; return printf(\"%f\\n\", sqrt(n)) < 0; }\n";

impl CCompiler {
    /// Compile and link a small program. `Err` says which of the two does
    /// not work, and what to install.
    pub fn probe(&self) -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("olang-c-compiler-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let tried = self.probe_in(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        tried
    }

    fn probe_in(&self, dir: &Path) -> Result<(), String> {
        let (source, object, linked) =
            (dir.join("small.c"), dir.join("small.o"), dir.join("small"));
        std::fs::write(&source, SMALL_PROGRAM).map_err(|e| format!("{}: {e}", source.display()))?;
        let works = |args: &[&std::ffi::OsStr]| {
            Command::new(&self.path)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|done| done.status.success())
        };
        let cannot = |what: &str| {
            Err(format!(
                "the C compiler `{}` ({}) cannot {what}.\n{}\nTo see what it says: echo 'int main(void) {{ return 0; }}' | {} -x c - -o /dev/null",
                self.name,
                self.path.display(),
                how_to_install(),
                self.name
            ))
        };
        if !works(&[
            "-c".as_ref(),
            source.as_os_str(),
            "-o".as_ref(),
            object.as_os_str(),
        ]) {
            return cannot("compile a small program");
        }
        if !works(&[
            object.as_os_str(),
            "-o".as_ref(),
            linked.as_os_str(),
            "-lm".as_ref(),
        ]) {
            return cannot("link a small program, so its linker or the C library is missing");
        }
        Ok(())
    }
}

/// What to install on this machine.
pub fn how_to_install() -> String {
    if cfg!(target_os = "macos") {
        return "Install Apple's Command Line Tools: xcode-select --install".into();
    }
    if cfg!(windows) {
        return "Native builds do not run on Windows yet. Use WSL.".into();
    }
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    match linux_package(&release) {
        Some(command) => format!("Install one: {command}"),
        None => "Install gcc or clang, and the C library's development files, with this system's package manager.".into(),
    }
}

/// The command that installs a C compiler, from `/etc/os-release`: by the
/// system's own name, else by those it says it is like.
fn linux_package(release: &str) -> Option<&'static str> {
    let value = |key: &str| {
        release
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim_matches(['"', '\'']))
    };
    let names = [value("ID"), value("ID_LIKE")];
    names
        .into_iter()
        .flatten()
        .flat_map(str::split_whitespace)
        .find_map(|name| match name {
            "debian" | "ubuntu" => Some("sudo apt install build-essential"),
            "fedora" | "rhel" | "centos" => Some("sudo dnf install gcc"),
            "arch" => Some("sudo pacman -S --needed base-devel"),
            "alpine" => Some("sudo apk add build-base"),
            "suse" | "opensuse" | "opensuse-tumbleweed" | "opensuse-leap" => {
                Some("sudo zypper install gcc")
            }
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_the_systems_own() {
        assert_eq!(
            linux_package("NAME=x\nID=ubuntu\nID_LIKE=debian\n"),
            Some("sudo apt install build-essential")
        );
        assert_eq!(
            linux_package("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n"),
            Some("sudo dnf install gcc")
        );
        assert_eq!(
            linux_package("ID=cachyos\nID_LIKE=arch\n"),
            Some("sudo pacman -S --needed base-devel")
        );
        assert_eq!(linux_package("ID=plan9\n"), None);
        assert_eq!(linux_package(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_compiler_that_fails_is_not_quoted() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken-cc");
        std::fs::write(
            &broken,
            "#!/bin/sh\necho 'small.c:1: fatal error' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        let compiler = find(broken.to_str()).unwrap();
        let why = compiler.probe().unwrap_err();
        assert!(
            why.contains("cannot compile a small program") && !why.contains("fatal error"),
            "{why}"
        );
        let missing = find(Some("no-such-c-compiler")).unwrap_err();
        assert!(missing.contains("no such program"), "{missing}");
    }
}
