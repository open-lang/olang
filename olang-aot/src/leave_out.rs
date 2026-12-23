//! Leaving out of a binary the parts of the engine its program cannot
//! reach.
//!
//! The runtime is one archive with all of olang's modules in it, and the
//! engine's dispatch names every module's function, so the linker's dead
//! code removal keeps them all: a program that prints a line carries the
//! HTTP client, TLS, PostgreSQL and SQLite. The capability profile
//! (capabilities.rs) knows which modules a program can reach. For the
//! others the link redefines the module's entry function as `olr_left_out`
//! (runtime/src/lib.rs), and what only that function kept alive goes with
//! it.
//!
//! The profile never misses a module the program can reach, so nothing
//! calls `olr_left_out`. If one is missed, it ends the program with a
//! message.

use std::io::Read;
use std::path::Path;

use crate::capabilities::Profile;

/// One entry function of the engine, and who can get to it.
struct Part {
    /// How its symbol reads: a path in the `olang` crate and how it ends.
    path: &'static str,
    end: &'static str,
    /// The modules of olang's whose functions reach it.
    needed_by: &'static [&'static str],
}

const fn part(path: &'static str, end: &'static str, needed_by: &'static [&'static str]) -> Part {
    Part {
        path,
        end,
        needed_by,
    }
}

/// The entries worth cutting. Each is reached from outside its module only
/// by the dispatch on a builtin's name (src/builtin.rs), but for what the
/// comments say.
const PARTS: &[Part] = &[
    part("6stdlib4http", "18call_http_function", &["http"]),
    part("6stdlib4http", "14serve_blocking", &["http"]),
    part("6stdlib2pg", "16call_pg_function", &["pg"]),
    // `pg.transaction` is the dispatch's own
    part("6stdlib2pg", "17transaction_begin", &["pg"]),
    part("6stdlib2pg", "15transaction_end", &["pg"]),
    // a simulated world's databases are SQLite too
    part("6stdlib2db", "16call_db_function", &["db", "sim"]),
    part("3sim7surface", "4call", &["sim"]),
    // asked only inside a simulated world, which `sim` makes
    part("3sim", "9intercept", &["sim"]),
    part("3sim", "5spawn", &["sim"]),
    part("6stdlib2fs", "16call_fs_function", &["fs"]),
    part("6stdlib4proc", "18call_proc_function", &["proc"]),
    part("6stdlib3pty", "17call_pty_function", &["pty"]),
    part("6stdlib2vt", "16call_vt_function", &["vt"]),
    part("6stdlib2os", "16call_os_function", &["os"]),
    // a generator's methods are its too, and `sim` hands out generators
    part(
        "6stdlib6random",
        "20call_random_function",
        &["random", "sim"],
    ),
    part("6stdlib5dates", "19call_dates_function", &["dates"]),
    part("6stdlib6crypto", "20call_crypto_function", &["crypto"]),
    part(
        "6stdlib8compress",
        "22call_compress_function",
        &["compress"],
    ),
    part("6stdlib4meta", "18call_meta_function", &["meta"]),
    part("6stdlib7runtime", "21call_runtime_function", &["runtime"]),
    part("6stdlib7runtime", "9call_host", &["runtime"]),
    part(
        "3ods",
        "10PlotModuleNtNtB7_6native9OvmModule8dispatch",
        &["plot"],
    ),
    part(
        "3ods",
        "11StatsModuleNtNtB7_6native9OvmModule8dispatch",
        &["stats"],
    ),
    part(
        "3ods",
        "11LearnModuleNtNtB7_6native9OvmModule8dispatch",
        &["learn"],
    ),
    part(
        "3ods",
        "9MatModuleNtNtB7_6native9OvmModule8dispatch",
        &["mat"],
    ),
    // only olang's own command line records or replays a run, and the
    // replay keeps SQLite
    part("8timeline", "8Timeline13record_result", &[]),
    part("8timeline", "8Timeline11replay_next", &[]),
    // The bytecode tier: the VM for olang code and its JIT. Two things turn
    // it on: `sim`, for a world's node that runs a program file, and the
    // runtime, for code that arrives while the program runs (`meta.eval`,
    // `runtime.load_module`). A program that can reach the latter reaches
    // every module to the profile, so it keeps all of these. `new` is here
    // to say so at once if another part of the engine ever makes one; the
    // others are the ways into the VM.
    part("3ovm4tier", "12BytecodeTier3new", &["sim"]),
    part("3ovm4tier", "12BytecodeTier13note_function", &["sim"]),
    part("3ovm4tier", "12BytecodeTier8try_call", &["sim"]),
    part(
        "3ovm4tier",
        "12BytecodeTier31try_call_function_value_keeping",
        &["sim"],
    ),
    part("3ovm4tier", "12BytecodeTier7try_hof", &["sim"]),
    part("3ovm4tier", "12BytecodeTier13try_hof_range", &["sim"]),
];

const LEFT_OUT: &str = "olr_left_out";

/// The linker flags that leave out of a binary what `profile` cannot
/// reach. None where the linker cannot (Apple's has no way to redefine a
/// symbol an archive defines), or for a runtime without `olr_left_out`.
pub(crate) fn link_args(profile: &Profile, runtime: &Path) -> Vec<String> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let unreached: Vec<&Part> = PARTS
        .iter()
        .filter(|p| !p.needed_by.iter().any(|m| profile.reaches_module(m)))
        .collect();
    if unreached.is_empty() {
        return Vec::new();
    }
    let index = archive_index(runtime).unwrap_or_default();
    if !symbols(&index).any(|s| s == LEFT_OUT) {
        return Vec::new();
    }
    symbols(&index)
        .filter(|s| unreached.iter().any(|p| is_part(s, p)))
        .map(|s| format!("-Wl,--defsym={s}={LEFT_OUT}"))
        .collect()
}

/// Whether `archive` defines `symbol`.
pub(crate) fn defines(archive: &Path, symbol: &str) -> bool {
    archive_index(archive).is_some_and(|index| symbols(&index).any(|s| s == symbol))
}

/// Whether the mangled `symbol` is `part` of the crate `olang`:
/// `_RNvNtNtCs<hash>_5olang6stdlib4http18call_http_function`.
fn is_part(symbol: &str, part: &Part) -> bool {
    symbol.starts_with("_R")
        && symbol.ends_with(part.end)
        && symbol
            .split_once("_5olang")
            .is_some_and(|(_, path)| path.starts_with(part.path))
}

/// The archive's symbol index, its first member: the number of symbols,
/// each one's offset, then their names. The archive itself is over a
/// gigabyte, so nothing more of it is read.
fn archive_index(archive: &Path) -> Option<Vec<u8>> {
    const HEADER: usize = 8 + 60;
    let mut file = std::fs::File::open(archive).ok()?;
    let mut header = [0u8; HEADER];
    file.read_exact(&mut header).ok()?;
    let name = std::str::from_utf8(&header[8..24]).ok()?.trim_end();
    let word = match name {
        "/" => 4,
        "/SYM64/" => 8,
        _ => return None,
    };
    if !header.starts_with(b"!<arch>\n") {
        return None;
    }
    let size: usize = std::str::from_utf8(&header[56..66])
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let mut index = vec![0u8; size];
    file.read_exact(&mut index).ok()?;
    let count = index
        .get(..word)?
        .iter()
        .fold(0usize, |n, byte| n << 8 | *byte as usize);
    let names = word.checked_mul(count.checked_add(1)?)?;
    (names <= size).then(|| index.split_off(names))
}

fn symbols(index: &[u8]) -> impl Iterator<Item = &str> {
    index
        .split(|byte| *byte == 0)
        .filter_map(|name| std::str::from_utf8(name).ok())
}

// Every test here reads a Linux runtime archive, so the module is Linux's
// alone (an unused import otherwise fails clippy on a Mac).
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A renamed function would stop being left out with nothing said.
    /// Needs the runtime archive, which tools/gate.sh names.
    #[test]
    fn every_part_is_a_function_of_the_runtime() {
        let Some(runtime) = std::env::var_os("OLANG_AOT_RUNTIME") else {
            return;
        };
        let index = archive_index(Path::new(&runtime)).expect("the runtime's symbol index");
        assert!(
            symbols(&index).any(|s| s == LEFT_OUT),
            "the runtime has no {LEFT_OUT}"
        );
        let missing: Vec<_> = PARTS
            .iter()
            .filter(|p| !symbols(&index).any(|s| is_part(s, p)))
            .map(|p| format!("{}..{}", p.path, p.end))
            .collect();
        assert!(missing.is_empty(), "no such function: {missing:?}");
    }

    /// A program that can simulate a world, or run code it is given while it
    /// runs, has olang code for the VM and must keep the JIT, or that code
    /// is up to 37 times slower with nothing said. One that cannot has
    /// neither. Checked by the symbols of the binary and by running it, for
    /// each way to name the builtins that bring code in.
    #[test]
    fn only_a_program_that_reaches_the_vm_keeps_the_jit() {
        if std::env::var_os("OLANG_AOT_RUNTIME").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("olang-aot-vm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let node = "fn count(n) = {\n    let mut total = 0\n    for i in 0..n {\n        total = total + i % 7\n    }\n    \
                    total\n}\nprintln(count(100000))\n";
        std::fs::write(dir.join("node.ol"), node).unwrap();
        let built = |name: &str, source: &str| {
            let file = dir.join(format!("{name}.ol"));
            let binary = dir.join(name);
            std::fs::write(&file, source).unwrap();
            let options = crate::BuildOptions {
                keep_symbols: true,
                ..Default::default()
            };
            crate::build(&file, &binary, &options).unwrap();
            let ran = std::process::Command::new(&binary)
                .current_dir(&dir)
                .output()
                .unwrap();
            let printed = String::from_utf8_lossy(&ran.stdout).into_owned();
            // what makes native code, in the binary's symbol names
            let compiles = b"8JitCache16specialize_group";
            let has_jit = std::fs::read(&binary)
                .unwrap()
                .windows(compiles.len())
                .any(|name| name == compiles);
            (printed, has_jit)
        };
        let world = "let w = sim.world({ seed: 1 })\nw.node(\"a\", [\"olang\", \"node.ol\"])\n\
                     println([w.run(sim.seconds(5)).outcome, 1])\n";
        let simulated = built("simulated", world);
        let plain = built("plain", "println([json.stringify([1, 2]), 1])\n");
        // `runtime` without the function that loads code
        let version = built("version", "println([len(runtime.version()) > 0, 1])\n");
        std::fs::write(dir.join("given.ol"), "share fn twice(n) = n * 2\n").unwrap();
        let loaded = "match LOAD(\"given.ol\", #{}) { Ok(m) => println([m.twice(4), 1]), Err(e) => println(e) }\n";
        let ways_in = [
            (
                "eval",
                "println([meta.eval(\"fn f(n) = n * 2\\nf(4)\"), 1])\n".to_string(),
            ),
            ("load", loaded.replace("LOAD", "runtime.load_module")),
            (
                "imported",
                format!(
                    "use runtime {{ load_module }}\n{}",
                    loaded.replace("LOAD", "load_module")
                ),
            ),
            (
                "value",
                format!(
                    "let bring = runtime.load_module\n{}",
                    loaded.replace("LOAD", "bring")
                ),
            ),
            (
                "module_value",
                format!(
                    "let r = runtime\n{}",
                    loaded.replace("LOAD", "r.load_module")
                ),
            ),
        ]
        .map(|(name, source)| (name, built(name, &source)));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(simulated, ("299995\n[\"done\", 1]\n".into(), true));
        assert_eq!(plain, ("[Ok(\"[1,2]\"), 1]\n".into(), false));
        assert_eq!(version, ("[true, 1]\n".into(), false));
        for (name, got) in ways_in {
            let answer = if name == "eval" {
                "[Ok(8), 1]\n"
            } else {
                "[8, 1]\n"
            };
            assert_eq!(got, (answer.into(), true), "{name}");
        }
    }
}
