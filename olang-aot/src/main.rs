//! `olang-aot`: the ahead-of-time compiler's command line, until `olang
//! build --native` hands to it.
//!
//!     olang-aot build FILE [-o OUT] [--emit-c] [--native-cpu] [-O0|-O1|-O2|-O3|-Os|-Oz] [-j N] [--keep-symbols] [-g0]
//!                     [--allow CAPABILITY,...|none] [--profile]
//!     olang-aot c FILE          the generated C, on stdout
//!     olang-aot check FILE [--file PATH | --all] [--format json]
//!                               whether FILE compiles natively, and which of
//!                               its functions are typed or boxed, and why
//!     olang-aot capabilities FILE   what FILE can reach (network, files, ...), as
//!                               `build` writes to OUT.capabilities.json

use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!(
        "usage: olang-aot build FILE [-o OUT] [--emit-c] [--native-cpu] [-O0|-O1|-O2|-O3|-Os|-Oz] [-j N] [--keep-symbols] [-g0] [--allow CAPABILITY,...|none] [--profile]"
    );
    eprintln!("       olang-aot c FILE");
    eprintln!("       olang-aot check FILE [--file PATH | --all] [--format text|json]");
    eprintln!("       olang-aot capabilities FILE");
    ExitCode::from(2)
}

/// `check`: what it says of the program, or of one of its files.
fn check(file: &Path, jobs: Option<usize>, only: Option<&Path>, all: bool, json: bool) -> ExitCode {
    let source = match std::fs::read_to_string(file) {
        Ok(source) => source,
        Err(e) => {
            eprintln!("error: {}: {e}", file.display());
            return ExitCode::FAILURE;
        }
    };
    let report = match olang_aot::check(
        file,
        &source,
        jobs.unwrap_or_else(olang_aot::split::default_jobs),
    ) {
        Ok(report) => report,
        Err(why) => {
            let program = file.display().to_string();
            if json {
                println!("{}", olang_aot::explain::refusal_json(&program, &why));
            } else {
                eprintln!("{program}: {why}");
            }
            return ExitCode::FAILURE;
        }
    };
    if json {
        println!("{}", report.to_json());
        return ExitCode::SUCCESS;
    }
    let text = match only {
        None if all => report.every_function(),
        None => report.summary(),
        Some(path) => match report.file(path) {
            Some(file) => file.listing(),
            None => {
                eprintln!(
                    "error: {} is not a file of {}",
                    path.display(),
                    report.program
                );
                return ExitCode::FAILURE;
            }
        },
    };
    print!("{text}");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    if cmd == "--version" {
        println!("olang-aot {}", olang::VERSION);
        return ExitCode::SUCCESS;
    }
    let mut file: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut opts = olang_aot::BuildOptions::default();
    let (mut only, mut all, mut json) = (None, false, false);
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => match it.next() {
                Some(o) => out = Some(PathBuf::from(o)),
                None => return usage(),
            },
            "--emit-c" => opts.keep_c = true,
            "--file" => match it.next() {
                Some(path) => only = Some(PathBuf::from(path)),
                None => return usage(),
            },
            "--all" => all = true,
            "--format" => match it.next().map(String::as_str) {
                Some("json") => json = true,
                Some("text") => json = false,
                _ => return usage(),
            },
            "-j" | "--jobs" => match it.next().and_then(|n| n.parse::<usize>().ok()) {
                Some(n) if n > 0 => opts.jobs = Some(n),
                _ => return usage(),
            },
            "--allow" => {
                let names = it
                    .next()
                    .map_or("", String::as_str)
                    .split(',')
                    .filter(|name| !matches!(*name, "" | "none"));
                match names
                    .map(olang_aot::capabilities::Capability::named)
                    .collect()
                {
                    Some(allowed) => opts.allowed = Some(allowed),
                    None => return usage(),
                }
            }
            "--native-cpu" => opts.native_cpu = true,
            "--keep-symbols" => opts.keep_symbols = true,
            "--profile" => opts.profile = true,
            "-g" => opts.debug_info = true,
            "-g0" => opts.debug_info = false,
            "-O0" | "-O1" | "-O2" | "-O3" | "-Os" | "-Oz" => opts.opt = a.clone(),
            s if s.starts_with('-') => return usage(),
            s => file = Some(PathBuf::from(s)),
        }
    }
    let Some(file) = file else {
        return usage();
    };
    match cmd.as_str() {
        "build" => {
            let out = out.unwrap_or_else(|| PathBuf::from(file.file_stem().unwrap_or_default()));
            match olang_aot::build(&file, &out, &opts) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "check" => check(&file, opts.jobs, only.as_deref(), all, json),
        "c" | "capabilities" => {
            let source = match std::fs::read_to_string(&file) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: {}: {e}", file.display());
                    return ExitCode::FAILURE;
                }
            };
            match olang_aot::compile(&file, &source) {
                Ok(out) => {
                    if cmd == "c" {
                        print!("{}", out.c);
                    } else {
                        print!("{}", out.capabilities.to_json(&file.display().to_string()));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{}: {e}", file.display());
                    ExitCode::FAILURE
                }
            }
        }
        _ => usage(),
    }
}
