//! Each module's C, kept between builds.
//!
//! A kept module is found by what is known before any C is made: the
//! compiler itself, the settings in the environment, the module's number,
//! path and tree. It holds the module's C with its lines and names
//! settled, what the generator asked of the rest of the program (view.rs)
//! and what the settling asked for names (debug.rs), each with its answer.
//! It is good when this program gives every one of those answers again;
//! otherwise the module's C is made as if nothing had been kept. So an
//! edit that moves a function's number or changes what a module shares
//! costs more C made, and never C that is out of date.
//!
//! `OLANG_AOT_KEEP=0` keeps and uses nothing. `OLANG_AOT_KEEP=check` makes
//! every module's C as well, and stops the build at a kept one that
//! differs.

use std::path::{Path, PathBuf};

use super::view::{Asked, Stored};
use super::{CompileError, Debug, Facts, Gen, Loader, Made, ModId, Part, Shared, View, Written};
use crate::debug::NamesUsed;
use crate::digest::Digest;
use crate::infer::Ty;
use crate::island::{Entry, Island};

/// The end of a kept file's name.
pub(crate) const EXTENSION: &str = "module";

pub(super) struct Store {
    dir: PathBuf,
    /// Of the compiler and the settings.
    made_by: Digest,
    pub(super) checking: bool,
}

/// Settings that change no module's C. Any other `OLANG...` variable counts
/// as one that may.
const NOT_IN_THE_C: &[&str] = &["OLANG_AOT_KEEP", "OLANG_AOT_TIMES", "OLANG_AOT_CACHE_DIR"];

impl Store {
    /// The store in `dir`; None when it is turned off, or the compiler
    /// cannot read itself.
    pub(super) fn open(dir: &Path) -> Option<Store> {
        let mode = std::env::var("OLANG_AOT_KEEP").unwrap_or_default();
        if mode == "0" {
            return None;
        }
        let compiler = std::fs::read(std::env::current_exe().ok()?).ok()?;
        let mut settings: Vec<(String, String)> = std::env::vars_os()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), format!("{value:?}")))
            .filter(|(name, _)| name.starts_with("OLANG") && !NOT_IN_THE_C.contains(&name.as_str()))
            .collect();
        settings.sort();
        let made_by = Digest::of(&(Digest::of_bytes(&compiler), settings));
        Some(Store {
            dir: dir.to_path_buf(),
            made_by,
            checking: mode == "check",
        })
    }

    fn file(&self, ld: &Loader, m: ModId, lines: bool) -> PathBuf {
        let module = &ld.mods[m];
        let found_by = (
            self.made_by,
            m,
            &module.path,
            &module.display,
            module.tree,
            lines,
        );
        self.dir
            .join(format!("{}.{EXTENSION}", Digest::of(&found_by).hex()))
    }

    /// What is kept for module `m`, whether or not it is still good.
    pub(super) fn find(&self, ld: &Loader, m: ModId, lines: bool) -> Option<Kept> {
        let path = self.file(ld, m, lines);
        let bytes = std::fs::read(&path).ok()?;
        let (bytes, digest) = bytes.split_last_chunk::<16>()?;
        if Digest::of_bytes(bytes) != Digest::from_bytes(*digest) {
            return None;
        }
        let mut rest = bytes;
        let kept = Kept::take(&mut rest).filter(|_| rest.is_empty())?;
        crate::used_now(&path);
        Some(kept)
    }

    /// Keep `kept` for module `m`. A build that cannot is only slower.
    fn keep(&self, ld: &Loader, m: ModId, lines: bool, kept: &Kept) {
        let path = self.file(ld, m, lines);
        let mut bytes = Vec::new();
        kept.put(&mut bytes);
        let digest = Digest::of_bytes(&bytes);
        bytes.extend(digest.bytes());
        // whole or not at all, for a build beside this one
        let partial = path.with_extension(format!("{}.part", std::process::id()));
        if std::fs::write(&partial, bytes)
            .and_then(|()| std::fs::rename(&partial, &path))
            .is_err()
        {
            let _ = std::fs::remove_file(&partial);
        }
    }
}

/// A module as the store has it.
pub(super) struct Kept {
    pub(super) facts: Facts,
    /// Its functions' lines and names settled with `names`.
    pub(super) part: Part,
    names: NamesUsed,
}

impl Kept {
    fn put(&self, to: &mut Vec<u8>) {
        let Kept {
            facts: Facts { owned, island },
            part,
            names,
        } = self;
        let Part {
            steps,
            stable_names,
            profiled,
            refused,
            asked,
        } = part;
        assert!(refused.is_none(), "a module with no C is not kept");
        owned.put(to);
        island.put(to);
        steps.put(to);
        let mut stable: Vec<(&String, &Digest)> = stable_names.iter().collect();
        stable.sort_by_key(|(name, _)| *name);
        stable.len().put(to);
        for (name, digest) in stable {
            name.put(to);
            digest.put(to);
        }
        profiled.put(to);
        asked.put(to);
        names.tokens.put(to);
        names.answers.put(to);
    }

    fn take(from: &mut &[u8]) -> Option<Kept> {
        let facts = Facts {
            owned: Stored::take(from)?,
            island: Stored::take(from)?,
        };
        let steps = Stored::take(from)?;
        let stable_names = Vec::<(String, Digest)>::take(from)?.into_iter().collect();
        let part = Part {
            steps,
            stable_names,
            profiled: bool::take(from)?,
            refused: None,
            asked: Asked::take(from)?,
        };
        Some(Kept {
            facts,
            part,
            names: NamesUsed {
                tokens: Stored::take(from)?,
                answers: Stored::take(from)?,
            },
        })
    }
}

/// Module `m`'s C with its lines and names settled: as it was kept, where
/// this program's names are the same, else settled here and, with `keep`,
/// kept for the next build.
pub(super) fn settle(
    shared: &Shared,
    m: ModId,
    made: Made,
    debug: &Debug,
    keep: bool,
) -> Result<Part, CompileError> {
    let checking = shared.store.as_ref().is_some_and(|store| store.checking);
    let mut part = match made {
        Made::Kept(kept) if debug.still_names(&kept.names) => {
            if checking {
                check(shared, m, &kept, debug)?;
            }
            return Ok(kept.part);
        }
        // its settled C has the old names: made again for its marks
        Made::Kept(_) => shared.make(m),
        Made::New(part) => part,
    };
    if let Some((_, refusal)) = part.refused {
        return Err(refusal);
    }
    let Some(store) = shared.store.as_ref().filter(|_| keep) else {
        for written in &mut part.steps {
            written.defs = debug.functions(&written.defs);
        }
        return Ok(part);
    };
    let names = settle_noting(&mut part, debug);
    let kept = Kept {
        facts: shared.facts[m].clone(),
        part,
        names,
    };
    store.keep(shared.ld, m, shared.lines, &kept);
    Ok(kept.part)
}

fn settle_noting(part: &mut Part, debug: &Debug) -> NamesUsed {
    let mut used = crate::debug::Used::default();
    for written in &mut part.steps {
        written.defs = debug.functions_noting(&written.defs, &mut used);
    }
    debug.names_used(used)
}

/// Make module `m`'s C anew and compare: an error when the kept one is not
/// the same, in any part of it.
fn check(shared: &Shared, m: ModId, kept: &Kept, debug: &Debug) -> Result<(), CompileError> {
    let mut part = Gen::new(View::new(shared, Some(m))).part(&[m]);
    let names = settle_noting(&mut part, debug);
    let facts = Facts::of(shared.ld, m, &shared.functions[m], shared.lines);
    let mut anew = Vec::new();
    let mut had = Vec::new();
    let differs = match &part.refused {
        Some(_) => "the program is refused",
        None => {
            Kept { facts, part, names }.put(&mut anew);
            kept.put(&mut had);
            "its C differs"
        }
    };
    if anew == had && !had.is_empty() {
        return Ok(());
    }
    let display = &shared.ld.mods[m].display;
    Err(CompileError::at(
        0,
        format!("{display}: the kept C is out of date ({differs}); a fault in olang-aot"),
    ))
}

impl Stored for Digest {
    fn put(&self, to: &mut Vec<u8>) {
        to.extend(self.bytes());
    }
    fn take(from: &mut &[u8]) -> Option<Digest> {
        let (digest, rest) = from.split_first_chunk::<16>()?;
        *from = rest;
        Some(Digest::from_bytes(*digest))
    }
}

impl Stored for Written {
    fn put(&self, to: &mut Vec<u8>) {
        let Written {
            defs,
            protos,
            statics,
            init,
            names,
        } = self;
        for text in [defs, protos, statics, init] {
            text.put(to);
        }
        names.put(to);
    }
    fn take(from: &mut &[u8]) -> Option<Written> {
        Some(Written {
            defs: Stored::take(from)?,
            protos: Stored::take(from)?,
            statics: Stored::take(from)?,
            init: Stored::take(from)?,
            names: Stored::take(from)?,
        })
    }
}

impl Stored for Island {
    fn put(&self, to: &mut Vec<u8>) {
        let Island { c, entries } = self;
        c.put(to);
        entries.put(to);
    }
    fn take(from: &mut &[u8]) -> Option<Island> {
        Some(Island {
            c: Stored::take(from)?,
            entries: Stored::take(from)?,
        })
    }
}

impl Stored for Entry {
    fn put(&self, to: &mut Vec<u8>) {
        let Entry { symbol, params } = self;
        symbol.put(to);
        params.put(to);
    }
    fn take(from: &mut &[u8]) -> Option<Entry> {
        Some(Entry {
            symbol: Stored::take(from)?,
            params: Stored::take(from)?,
        })
    }
}

/// The kinds a typed entry takes (island.rs, `kinds`): a number, or a list
/// of numbers.
impl Stored for Ty {
    fn put(&self, to: &mut Vec<u8>) {
        match self {
            Ty::Int => to.push(0),
            Ty::Float => to.push(1),
            Ty::List(of) => {
                to.push(2);
                of.put(to);
            }
            other => unreachable!("an island's entry takes a {other:?}"),
        }
    }
    fn take(from: &mut &[u8]) -> Option<Ty> {
        let (kind, rest) = from.split_first()?;
        *from = rest;
        match kind {
            0 => Some(Ty::Int),
            1 => Some(Ty::Float),
            2 => Some(Ty::List(Box::new(Ty::take(from)?))),
            _ => None,
        }
    }
}
