//! `--profile`: a binary that samples itself and writes its profile when it
//! ends, as the document `olang profile --format json` writes.
//!
//! `rt/profile.c` is the sampler, linked into such a binary only. What it
//! sees are addresses. This file makes the table that says which olang
//! function each is in, with the functions the C compiler inlined there, and
//! whether that code is typed or boxed. It is read from the debug
//! information once the program is linked, and goes into the binary, which
//! can then lose its symbols.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use gimli::{AttributeValue, DebuggingInformationEntry};
use object::{Object, ObjectSection, ObjectSymbol, SectionKind, SymbolKind};

pub(crate) const SAMPLER: &str = include_str!("rt/profile.c");

/// The section of the table in an ELF file.
pub(crate) const SECTION: &str = ".olang_profile";

/// What the sampler is told of a program besides its functions.
pub(crate) struct Program {
    /// The file it was built from, as it was given.
    pub file: String,
    /// Boxed, with the runtime (and so more than one thread).
    pub boxed: bool,
}

/// Why a program cannot be built with `--profile`, if it cannot.
pub(crate) fn refusal(debug_info: bool) -> Option<&'static str> {
    if !(cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || cfg!(all(target_os = "macos", target_arch = "aarch64")))
    {
        return Some("--profile works on Linux on x86_64 and on macOS on arm64");
    }
    (!debug_info).then_some("--profile needs the debug information that -g0 leaves out")
}

/// The flags the program's C is compiled with: calls into the engine say
/// what they call (olang_boxed.h).
pub(crate) const C_FLAG: &str = "-DOL_SAMPLED";

/// The flags for the sampler itself in a program built with `flags`.
pub(crate) fn sampler_flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .cloned()
        .chain(["-O2", "-g0"].map(String::from))
        .collect()
}

/// What the link is given for the sampler: on Linux every thread the
/// program makes is made through it.
pub(crate) fn link_args() -> Option<&'static str> {
    cfg!(target_os = "linux").then_some("-Wl,--wrap=pthread_create")
}

// The kinds of frames, as profile.c numbers them.
const TYPED: u32 = 0;
const BOXED: u32 = 1;
/// The C runtime or the engine.
const RUNTIME: u32 = 2;
/// Generated C that stands for no olang function (a wrapper).
const HIDDEN: u32 = 3;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Frame {
    name: String,
    file: String,
    line: u32,
    kind: u32,
}

/// A stretch of addresses in a frame. Of two that hold an address the
/// deeper one is the innermost function there.
struct Stretch {
    start: u64,
    end: u64,
    depth: u32,
    node: u32,
}

#[derive(Default)]
struct Table {
    frames: Vec<Frame>,
    frame_ids: HashMap<Frame, u32>,
    /// A frame, and the node it is inlined in plus 1.
    nodes: Vec<(u32, u32)>,
    stretches: Vec<Stretch>,
}

impl Table {
    fn node(&mut self, frame: Frame, outer: u32) -> u32 {
        let next = self.frames.len() as u32;
        let id = *self.frame_ids.entry(frame).or_insert_with_key(|frame| {
            self.frames.push(frame.clone());
            next
        });
        self.nodes.push((id, outer));
        self.nodes.len() as u32
    }

    /// The table as profile.c reads it. Addresses count from `base`.
    fn bytes(mut self, program: &Program, base: u64) -> Vec<u8> {
        let mut strings = Vec::new();
        let mut string_ids: HashMap<String, u32> = HashMap::new();
        let mut string = |text: &str| {
            *string_ids.entry(text.to_string()).or_insert_with(|| {
                let at = strings.len() as u32;
                strings.extend(text.bytes().filter(|b| *b != 0));
                strings.push(0);
                at
            })
        };
        let mut body: Vec<u32> = Vec::new();
        for f in &self.frames {
            body.extend([string(&f.name), string(&f.file), f.line, f.kind]);
        }
        for (frame, outer) in &self.nodes {
            body.extend([*frame, *outer]);
        }
        let ranges = flatten(&mut self.stretches);
        for (start, node) in &ranges {
            body.extend([start.saturating_sub(base) as u32, *node]);
        }
        let (file, version) = (string(&program.file), string(olang::version::VERSION));
        let counts = [
            self.frames.len(),
            self.nodes.len(),
            ranges.len(),
            strings.len(),
        ];
        let size = 8 + 8 * 4 + body.len() * 4 + strings.len();
        let head = counts.into_iter().map(|n| n as u32).chain([
            file,
            version,
            program.boxed as u32,
            size as u32,
        ]);
        let mut out = b"OLPROF01".to_vec();
        out.extend(head.chain(body).flat_map(u32::to_le_bytes));
        out.extend(strings);
        out
    }
}

/// Where the innermost node changes, in order: an address, and the node from
/// there on (0 for none).
fn flatten(stretches: &mut [Stretch]) -> Vec<(u64, u32)> {
    stretches.sort_by_key(|s| s.start);
    let mut edges: Vec<u64> = stretches.iter().flat_map(|s| [s.start, s.end]).collect();
    edges.sort_unstable();
    edges.dedup();
    let mut open: BTreeSet<(u32, u32, u64)> = BTreeSet::new();
    let mut next = 0;
    let mut out: Vec<(u64, u32)> = Vec::new();
    for at in edges {
        while let Some(s) = stretches.get(next).filter(|s| s.start <= at) {
            open.insert((s.depth, s.node, s.end));
            next += 1;
        }
        // only the innermost is asked for, so the others may stay when over
        while open.last().is_some_and(|(_, _, end)| *end <= at) {
            open.pop_last();
        }
        let node = open.last().map_or(0, |(_, node, _)| *node);
        if out.last().is_none_or(|(_, last)| *last != node) {
            out.push((at, node));
        }
    }
    out
}

type Slice<'a> = gimli::EndianSlice<'a, gimli::LittleEndian>;
type Entry<'u, 'a> = DebuggingInformationEntry<'u, 'u, Slice<'a>>;

/// One of the program's units while it is read.
struct Unit<'t, 'a> {
    dwarf: &'t gimli::Dwarf<Slice<'a>>,
    unit: &'t gimli::Unit<Slice<'a>>,
    /// The path of each of its files, by number.
    files: Vec<String>,
    /// What its olang functions are.
    kind: u32,
    /// Frames by where the function is declared, None for one to leave out.
    declared: HashMap<gimli::UnitOffset, Option<Frame>>,
    sources: &'t mut HashMap<String, String>,
}

impl<'a> Unit<'_, 'a> {
    fn text(&self, value: AttributeValue<Slice<'a>>) -> Option<Cow<'a, str>> {
        Some(
            self.dwarf
                .attr_string(self.unit, value)
                .ok()?
                .to_string_lossy(),
        )
    }

    /// The function a function's code, or an inlined copy of it, is of.
    fn frame(&mut self, entry: &Entry<'_, 'a>) -> gimli::Result<Option<Frame>> {
        let at = entry.offset();
        if let Some(known) = self.declared.get(&at) {
            return Ok(known.clone());
        }
        let mut origin = None;
        for attribute in [gimli::DW_AT_abstract_origin, gimli::DW_AT_specification] {
            if let Some(AttributeValue::UnitRef(of)) = entry.attr_value(attribute)? {
                origin = Some(of);
                break;
            }
        }
        let frame = if let Some(origin) = origin {
            let unit = self.unit;
            self.frame(&unit.entry(origin)?)?
        } else {
            let name = entry
                .attr_value(gimli::DW_AT_name)?
                .and_then(|v| self.text(v));
            let file = match entry.attr_value(gimli::DW_AT_decl_file)? {
                Some(AttributeValue::FileIndex(n)) => self.files.get(n as usize).cloned(),
                Some(v) => v
                    .udata_value()
                    .and_then(|n| self.files.get(n as usize).cloned()),
                None => None,
            };
            let line = entry
                .attr_value(gimli::DW_AT_decl_line)?
                .and_then(|v| v.udata_value())
                .unwrap_or(0) as u32;
            match (name, file) {
                (Some(name), Some(file)) => Some(self.named(&name, file, line)),
                _ => None,
            }
        };
        self.declared.insert(at, frame.clone());
        Ok(frame)
    }

    /// The frame of the C function `name` (debug.rs has how olang's are
    /// named), declared at a line of `file`.
    fn named(&mut self, name: &str, file: String, line: u32) -> Frame {
        let stem = crate::debug::sanitize(
            &Path::new(&file)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy(),
        );
        let olang = if name == "ol_program" {
            Some("top_level")
        } else {
            name.rfind(&format!("__{stem}")).map(|at| &name[..at])
        };
        if file != crate::debug::NOT_OLANG
            && let Some(olang) = olang
        {
            let name = match olang {
                "top_level" => "top level".to_string(),
                "lambda" => {
                    let source = self
                        .sources
                        .entry(file.clone())
                        .or_insert_with(|| std::fs::read_to_string(&file).unwrap_or_default());
                    match function_around(source, line) {
                        Some(f) => format!("<lambda in {f}>"),
                        None => "<lambda>".to_string(),
                    }
                }
                _ => olang.to_string(),
            };
            return Frame {
                name,
                file,
                line,
                kind: self.kind,
            };
        }
        match name.strip_prefix("ol_") {
            Some(helper) if !helper.starts_with("prof_") => Frame {
                name: helper.to_string(),
                file: String::new(),
                line: 0,
                kind: RUNTIME,
            },
            _ => Frame {
                name: String::new(),
                file: String::new(),
                line: 0,
                kind: HIDDEN,
            },
        }
    }
}

/// The function `line` of a source file is in, by its indentation: the last
/// `fn` above it that nothing as far to the left has ended since.
fn function_around(source: &str, line: u32) -> Option<&str> {
    let lines: Vec<&str> = source.lines().take(line as usize).collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    // how far left the lines below have come
    let mut left = usize::MAX;
    for (below, text) in lines.iter().rev().enumerate() {
        let code = text.trim_start();
        if code.is_empty() || code.starts_with("//") {
            continue;
        }
        let declared = ["share ", "pub ", "async "]
            .iter()
            .fold(code, |c, word| c.strip_prefix(word).unwrap_or(c));
        if let Some(rest) = declared.strip_prefix("fn ")
            && (below == 0 || indent(text) < left)
        {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            return Some(&rest[..end]);
        }
        if !(below == 0 && code.starts_with(['}', ')', ']'])) {
            left = left.min(indent(text));
        }
    }
    None
}

/// The table for a linked program. `file` holds its debug information: the
/// binary itself before it is stripped, or on macOS the file in its dSYM.
pub(crate) fn table(file: &Path, program: &Program) -> Result<Vec<u8>, String> {
    let shown = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let data = std::fs::File::open(file).map_err(|e| shown(&e))?;
    // SAFETY: this build has just written the file, and changes it no more
    // while it is read.
    let data = unsafe { memmap2::Mmap::map(&data) }.map_err(|e| shown(&e))?;
    let object = object::File::parse(&*data).map_err(|e| shown(&e))?;
    read(&object, program).map_err(|e| shown(&e))
}

fn read(object: &object::File, program: &Program) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let sections = gimli::DwarfSections::load(|id| -> Result<Cow<[u8]>, object::Error> {
        object
            .section_by_name(id.name())
            .map_or(Ok(Cow::Borrowed(&[][..])), |s| s.uncompressed_data())
    })?;
    let dwarf = sections.borrow(|s| gimli::EndianSlice::new(s, gimli::LittleEndian));
    // the debug information of functions the linker dropped is still there
    let code: Vec<(u64, u64)> = object
        .sections()
        .filter(|s| s.kind() == SectionKind::Text)
        .map(|s| (s.address(), s.address() + s.size()))
        .collect();
    let kept = |start: u64, end: u64| {
        start < end && code.iter().any(|(from, to)| *from <= start && end <= *to)
    };
    let mut table = Table::default();
    let mut sources = HashMap::new();
    let mut units = dwarf.units();
    while let Some(header) = units.next()? {
        let unit = dwarf.unit(header)?;
        let Some(files) = program_files(&dwarf, &unit)? else {
            continue;
        };
        let kind = if program.boxed && !is_island(&dwarf, &unit)? {
            BOXED
        } else {
            TYPED
        };
        let mut reading = Unit {
            dwarf: &dwarf,
            unit: &unit,
            files,
            kind,
            declared: HashMap::new(),
            sources: &mut sources,
        };
        // the node (plus 1) each open entry puts its children in
        let mut open: Vec<(isize, u32, u32)> = Vec::new();
        let mut entries = unit.entries();
        let mut depth = 0;
        while let Some((step, entry)) = entries.next_dfs()? {
            depth += step;
            open.retain(|(at, ..)| *at < depth);
            let function = entry.tag() == gimli::DW_TAG_subprogram;
            if !function && entry.tag() != gimli::DW_TAG_inlined_subroutine {
                continue;
            }
            let (outer, inlined) = if function {
                (0, 0)
            } else {
                open.last()
                    .map_or((0, 0), |(_, node, depth)| (*node, *depth))
            };
            let mut ranges = Vec::new();
            let mut found = dwarf.die_ranges(&unit, entry)?;
            while let Some(range) = found.next()? {
                if kept(range.begin, range.end) {
                    ranges.push(range);
                }
            }
            if ranges.is_empty() {
                continue;
            }
            let Some(frame) = reading.frame(entry)? else {
                continue;
            };
            // a helper inlined in an olang function is that function's work
            if !function && frame.kind >= RUNTIME {
                continue;
            }
            let node = table.node(frame, outer);
            for range in ranges {
                table.stretches.push(Stretch {
                    start: range.begin,
                    end: range.end,
                    depth: inlined + 1,
                    node,
                });
            }
            open.push((depth, node, inlined + 1));
        }
    }
    for symbol in object.symbols().filter(|s| s.kind() == SymbolKind::Text) {
        // (a Mach-O name has another underscore before it)
        let Some(name) = symbol
            .name()
            .ok()
            .and_then(|n| n.strip_prefix("olr_").or_else(|| n.strip_prefix("_olr_")))
        else {
            continue;
        };
        let (start, end) = (symbol.address(), symbol.address() + symbol.size());
        if kept(start, end) {
            let node = table.node(
                Frame {
                    name: name.to_string(),
                    file: String::new(),
                    line: 0,
                    kind: RUNTIME,
                },
                0,
            );
            table.stretches.push(Stretch {
                start,
                end,
                depth: 1,
                node,
            });
        }
    }
    if !table.frames.iter().any(|f| f.kind < RUNTIME) {
        return Err("no olang functions in its debug information".into());
    }
    Ok(table.bytes(program, object.relative_address_base()))
}

/// The files of a unit of the program's C, by number; None for a unit of
/// anything else (the engine, jemalloc).
fn program_files<'a>(
    dwarf: &gimli::Dwarf<Slice<'a>>,
    unit: &gimli::Unit<Slice<'a>>,
) -> gimli::Result<Option<Vec<String>>> {
    let Some(lines) = &unit.line_program else {
        return Ok(None);
    };
    let header = lines.header();
    let mut files = Vec::new();
    // version 5 numbers them from 0, the ones before it from 1
    if header.version() < 5 {
        files.push(String::new());
    }
    for file in header.file_names() {
        let mut path = PathBuf::new();
        if let Some(dir) = file.directory(header) {
            path.push(&*dwarf.attr_string(unit, dir)?.to_string_lossy());
        }
        let name = dwarf.attr_string(unit, file.path_name())?.to_string_lossy();
        if name == crate::debug::NOT_OLANG {
            path = PathBuf::new();
        }
        path.push(&*name);
        files.push(path.display().to_string());
    }
    Ok(files
        .iter()
        .any(|f| f == crate::debug::NOT_OLANG)
        .then_some(files))
}

/// Whether a unit of a boxed program is an island: typed code, which has the
/// typed runtime's way out of an error (olang_rt.h).
fn is_island<'a>(
    dwarf: &gimli::Dwarf<Slice<'a>>,
    unit: &gimli::Unit<Slice<'a>>,
) -> gimli::Result<bool> {
    let mut tree = unit.entries_tree(None)?;
    let mut children = tree.root()?.children();
    while let Some(child) = children.next()? {
        let entry = child.entry();
        if entry.tag() == gimli::DW_TAG_variable
            && let Some(name) = entry.attr_value(gimli::DW_AT_name)?
            && dwarf.attr_string(unit, name)?.slice() == b"ol_island_jmp"
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where a linked Mach-O binary's code is. The table goes in by linking once
/// more, and must not have moved it.
pub(crate) fn code_place(binary: &Path) -> Result<Vec<(u64, u64)>, String> {
    let data = std::fs::read(binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let object = object::File::parse(&*data).map_err(|e| format!("{}: {e}", binary.display()))?;
    Ok(object
        .sections()
        .filter(|s| s.kind() == SectionKind::Text)
        .map(|s| (s.address(), s.size()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_function_has_an_address() {
        let stretch = |start, end, depth, node| Stretch {
            start,
            end,
            depth,
            node,
        };
        // 2 is inlined in 1, and 3 in 2, whose code is in two pieces
        let mut all = [
            stretch(10, 50, 1, 1),
            stretch(20, 40, 2, 2),
            stretch(22, 25, 3, 3),
            stretch(30, 35, 3, 3),
            stretch(60, 70, 1, 4),
        ];
        let want = [
            (10, 1),
            (20, 2),
            (22, 3),
            (25, 2),
            (30, 3),
            (35, 2),
            (40, 1),
            (50, 0),
            (60, 4),
            (70, 0),
        ];
        assert_eq!(flatten(&mut all), want);
    }

    #[test]
    fn a_lambda_is_in_the_function_around_it() {
        let source = "\
fn one(xs) = map(xs, (x) => x + 1)
share fn two(xs) = {
    let a = 1
    map(xs, (x) => {
        x
    })
}
let top = map([1], (x) => x)
";
        assert_eq!(function_around(source, 1), Some("one"));
        assert_eq!(function_around(source, 4), Some("two"));
        assert_eq!(function_around(source, 8), None);
    }
}
