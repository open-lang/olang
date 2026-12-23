//! A rebuild does only what changed and is never stale: whatever the last
//! build left, the binary is the one a build from nothing makes.
//!
//! Needs a C compiler and the runtime archive; skipped without them.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAM: &str =
    "use json\nuse part { twice }\n\nlet read = json.parse(\"[1, 2, 3]\")\nprintln(twice(read))\n";
/// Where a binary's debug information is, from its folder.
const DEBUG_FILE: &str = if cfg!(target_os = "macos") {
    "prog.dSYM/Contents/Resources/DWARF/prog"
} else {
    "prog.debug"
};
const PART: &str = "share fn twice(x) = to_string(x) + \" and \" + to_string(x)\n";

struct Project {
    dir: PathBuf,
    runtime: PathBuf,
}

impl Project {
    fn build_command(&self, cache: &str, out: &str, args: &[&str]) -> Command {
        let mut build = Command::new(env!("CARGO_BIN_EXE_olang-aot"));
        build
            .current_dir(&self.dir)
            .args(["build", "main.ol", "-O0", "-j", "2", "-o", out])
            .args(args)
            // even this program in units, so its objects and its link are kept
            .env("OLANG_AOT_MIN_UNIT_BYTES", "1")
            .env("OLANG_AOT_UNIT_BYTES", "2048")
            .env("OLANG_AOT_CACHE_DIR", self.dir.join(cache))
            .env("OLANG_AOT_RUNTIME", &self.runtime)
            .env("OLANG_AOT_TIMES", "1");
        build
    }

    /// Build; whether it linked.
    fn build(&self, args: &[&str]) -> bool {
        linked(
            &self
                .build_command("cache", "out/prog", args)
                .output()
                .unwrap(),
        )
    }

    fn binary(&self) -> Vec<u8> {
        std::fs::read(self.dir.join("out/prog")).unwrap()
    }

    fn prints(&self) -> String {
        String::from_utf8(
            Command::new(self.dir.join("out/prog"))
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
    }

    /// The binary and debug file are those of a build with nothing kept.
    /// On macOS the paths of the objects count in the binary's UUID, so
    /// there the empty cache stands where the kept one was. `OUT.dSYM` is
    /// not compared.
    fn assert_as_from_nothing(&self, args: &[&str], when: &str) {
        let files = |dir: &Path| {
            (
                std::fs::read(dir.join("prog")).unwrap(),
                std::fs::read(dir.join("prog.debug")).ok(),
            )
        };
        let kept = files(&self.dir.join("out"));
        let _ = std::fs::remove_dir_all(self.dir.join("fresh"));
        std::fs::create_dir_all(self.dir.join("fresh")).unwrap();
        let (cache, kept_cache) = (self.dir.join("cache"), self.dir.join("cache.kept"));
        if cfg!(target_os = "macos") {
            std::fs::rename(&cache, &kept_cache).unwrap();
        }
        let empty = if cfg!(target_os = "macos") {
            "cache"
        } else {
            "fresh/cache"
        };
        let built = self
            .build_command(empty, "fresh/prog", args)
            .output()
            .unwrap();
        if cfg!(target_os = "macos") {
            std::fs::remove_dir_all(&cache).unwrap();
            std::fs::rename(&kept_cache, &cache).unwrap();
        }
        assert!(linked(&built));
        assert!(
            kept == files(&self.dir.join("fresh")),
            "{when}: not what a build from nothing makes"
        );
    }
}

fn linked(built: &Output) -> bool {
    let said = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "the build failed: {said}");
    said.lines()
        .any(|l| l.starts_with("time:") && l.ends_with(" link"))
}

const PRINTED: &str = "Ok([1, 2, 3]) and Ok([1, 2, 3])\n";

/// A project of the test's own, built once, and whether a build of it can
/// be skipped (a linker with no list of what it read links every time).
/// Each test has its own folder and cache, so they run side by side.
fn built_project(test: &str) -> Option<(Project, bool)> {
    let Some(runtime) = std::env::var_os("OLANG_AOT_RUNTIME").map(PathBuf::from) else {
        eprintln!("no OLANG_AOT_RUNTIME; skipped");
        return None;
    };
    let dir =
        std::env::temp_dir().join(format!("olang-aot-rebuilds-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    // the lean runtime where there is one, as a link the test can point
    // elsewhere
    let lean = runtime.with_file_name("libolang_aot_runtime_lean.a");
    let archive = std::fs::canonicalize(if lean.is_file() { lean } else { runtime }).unwrap();
    let runtime = dir.join("runtime.a");
    std::os::unix::fs::symlink(&archive, &runtime).unwrap();
    std::fs::write(dir.join("main.ol"), PROGRAM).unwrap();
    std::fs::write(dir.join("part.ol"), PART).unwrap();
    let p = Project { dir, runtime };
    assert!(p.build(&[]), "the first build links");
    assert_eq!(p.prints(), PRINTED);
    let skips = !p.build(&[]);
    Some((p, skips))
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn an_edit_is_built_and_undone() {
    let Some((p, _)) = built_project("edit") else {
        return;
    };
    let first = p.binary();
    p.assert_as_from_nothing(&[], "nothing changed");
    std::fs::write(p.dir.join("part.ol"), PART.replace(" and ", " or ")).unwrap();
    assert!(p.build(&[]), "an edit is linked");
    assert_eq!(p.prints(), PRINTED.replace(" and ", " or "));
    p.assert_as_from_nothing(&[], "an edit");
    std::fs::write(p.dir.join("part.ol"), PART).unwrap();
    assert!(p.build(&[]), "an edit undone is linked");
    assert!(p.binary() == first);
}

#[test]
fn what_the_binary_is_made_with_counts() {
    let Some((p, skips)) = built_project("made-with") else {
        return;
    };
    assert!(p.build(&["-O1"]), "another optimization level is linked");
    p.assert_as_from_nothing(&["-O1"], "-O1");
    assert!(p.build(&["--keep-symbols"]), "--keep-symbols is linked");
    assert!(p.build(&[]));
    let system = p
        .build_command("cache", "out/prog", &[])
        .env("OLANG_AOT_JEMALLOC", "0")
        .output()
        .unwrap();
    assert!(linked(&system), "another allocator is linked");
    assert!(p.build(&[]));
    // the same runtime as another file: what the linker reads changed
    let copy = p.dir.join("copy.a");
    std::fs::copy(&p.runtime, &copy).unwrap();
    std::fs::remove_file(&p.runtime).unwrap();
    std::os::unix::fs::symlink(&copy, &p.runtime).unwrap();
    assert!(p.build(&[]), "a new runtime is linked");
    assert_eq!(p.build(&[]), !skips);
    // another C compiler: a script that is `cc` but says another version
    let cc = p.dir.join("cc");
    std::fs::write(
        &cc,
        "#!/bin/sh\n[ \"$1\" = --version ] && echo another && exit\nexec cc \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&cc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let built = p
        .build_command("cache", "out/prog", &[])
        .env("CC", &cc)
        .output()
        .unwrap();
    assert!(linked(&built), "another C compiler is linked");
}

#[test]
fn a_damaged_output_is_made_again() {
    let Some((p, _)) = built_project("damage") else {
        return;
    };
    let first = p.binary();
    for damaged in ["prog", DEBUG_FILE] {
        let file = p.dir.join("out").join(damaged);
        std::fs::remove_file(&file).unwrap();
        assert!(p.build(&[]), "{damaged} gone is linked");
        std::fs::write(&file, "not a binary").unwrap();
        assert!(p.build(&[]), "{damaged} written over is linked");
        assert!(p.binary() == first);
    }
}

/// Stopped after each of `delays` (ms), the next build is whole.
fn stopped_builds(test: &str, delays: &[u64]) {
    let Some((p, _)) = built_project(test) else {
        return;
    };
    for delay in delays {
        let word = format!(" <{delay}> ");
        std::fs::write(p.dir.join("part.ol"), PART.replace(" and ", &word)).unwrap();
        let mut building = p
            .build_command("cache", "out/prog", &[])
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(*delay));
        let _ = building.kill();
        let _ = building.wait();
        p.build(&[]);
        assert_eq!(
            p.prints(),
            PRINTED.replace(" and ", &word),
            "stopped after {delay} ms"
        );
    }
    p.assert_as_from_nothing(&[], "stopped builds");
    // and the next link clears what they left beside the binary
    assert!(p.build(&["--keep-symbols"]));
    let left: Vec<_> = std::fs::read_dir(p.dir.join("out"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(".part"))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[test]
fn a_build_stopped_early_leaves_nothing_trusted() {
    stopped_builds("stopped-early", &[5, 20, 40, 80, 120]);
}

#[test]
fn a_build_stopped_late_leaves_nothing_trusted() {
    stopped_builds("stopped-late", &[160, 200, 250, 300, 400]);
}

/// How many modules' C a build made, where the others' was kept.
fn modules_made(built: &Output) -> usize {
    let said = String::from_utf8_lossy(&built.stderr);
    let note = said
        .lines()
        .find_map(|l| l.strip_prefix("note: made the C of "))
        .expect("a count of modules made");
    note.split(' ').next().unwrap().parse().unwrap()
}

/// A module's kept C depends on the modules it uses: each edit here is to
/// one file, and most change the C of another. `OLANG_AOT_KEEP=check` also
/// makes every module's C and fails on a kept one that is not the same.
#[test]
fn kept_c_is_never_out_of_date() {
    let Some((p, _)) = built_project("kept") else {
        return;
    };
    let profiles = std::cell::RefCell::new(std::collections::HashSet::new());
    let build = |when: &str| {
        let built = p
            .build_command("cache", "out/prog", &[])
            .env("OLANG_AOT_KEEP", "check")
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{when}: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        // what the program can reach is worked out anew, kept C or not
        let mut asked = Command::new(env!("CARGO_BIN_EXE_olang-aot"));
        let asked = asked
            .current_dir(&p.dir)
            .args(["capabilities", "main.ol"])
            .output()
            .unwrap();
        let beside = std::fs::read(p.dir.join("out/prog.capabilities.json")).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&beside),
            String::from_utf8_lossy(&asked.stdout),
            "{when}"
        );
        profiles.borrow_mut().insert(beside);
        modules_made(&built)
    };
    assert_eq!(build("nothing changed"), 0);
    let main = "use part { STEP, total, twice }\n\nprintln(total(1) + STEP)\nprintln(@twice(4))\n";
    let part = "share type Count = Int\nshare let STEP = 2\nmeta fn twice(e) = `(${e}) + (${e})`\n\
                share fn total(n: Count) = n + STEP\n";
    // each edit: the two files after it, and what the program prints
    let added = part.replace("share fn", "fn added(a) = a\nshare fn");
    let default = added.replace("(n: Count) = n", "(n: Count, by = 5) = n + by");
    let wider = default.replace("Count = Int", "Count = Int | String");
    let value = wider.replace(
        "share fn total(n: Count, by = 5) = n + by",
        "share let total = (n) => n",
    );
    let macro_changed = value.replace("(${e}) + (${e})", "(${e}) * 5");
    let renamed = (
        main.replace("total", "whole"),
        macro_changed.replace("total", "whole"),
    );
    // the C of a function has its line and its file's number
    let moved = format!("\n{part}");
    let renumbered = format!("use first {{ one }}\n{main}");
    std::fs::write(p.dir.join("first.ol"), "share fn one() = 1\n").unwrap();
    let reads = "use json\nprintln(json.parse(\"[1]\"))\nprintln(fs.exists(\"none\"))\n";
    let edits = [
        ("new imports", main, part, "5\n8\n"),
        ("a declaration a line further down", main, &moved, "5\n8\n"),
        ("another number for the file", &renumbered, part, "5\n8\n"),
        ("a new function", main, &added, "5\n8\n"),
        ("a changed type", main, &wider, "10\n8\n"),
        ("a function made a value", main, &value, "5\n8\n"),
        ("a changed macro", main, &macro_changed, "5\n20\n"),
        ("a renamed export", &renamed.0, &renamed.1, "5\n20\n"),
        (
            "a file no longer used",
            reads,
            "share fn unused() = 1\n",
            "Ok([1])\nfalse\n",
        ),
        ("the first edit again", main, part, "5\n8\n"),
    ];
    for (when, main, part, prints) in edits {
        std::fs::write(p.dir.join("main.ol"), main).unwrap();
        std::fs::write(p.dir.join("part.ol"), part).unwrap();
        build(when);
        assert_eq!(p.prints(), prints, "{when}");
    }
    assert!(
        profiles.borrow().len() > 1,
        "no edit changed what the program can reach"
    );
    p.assert_as_from_nothing(&[], "after the edits");
    // a kept file written over is not used
    for entry in std::fs::read_dir(p.dir.join("cache")).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|e| e == "module") {
            let mut bytes = std::fs::read(&file).unwrap();
            let middle = bytes.len() / 2;
            bytes[middle] ^= 1;
            std::fs::write(&file, bytes).unwrap();
        }
    }
    assert!(build("damaged") > 0);
}
