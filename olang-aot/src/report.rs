//! What an uncaught error needs to be reported as `olang run` reports it:
//! the program's source lines, and the column of the statement each line
//! starts, since `olang run` places an error at the innermost statement
//! running when it was raised, by line and column.

use std::collections::BTreeMap;
use std::fmt::Write;

use olang::ast::Program;

/// Where a statement starts, as one number: the line in the low 23 bits,
/// the column above them (0, for the line's statement, when it does not
/// fit). The generated code passes it on as it is; the report takes it
/// apart (`OL_LINE` and `OL_COLUMN` in olang_rt.h, `olr_die`).
pub fn place(line: u32, column: u32) -> u32 {
    let column = if line == 0 || column > 511 { 0 } else { column };
    line.min(LINE_BITS) | column << 23
}

const LINE_BITS: u32 = (1 << 23) - 1;

/// The line of a place.
pub fn line_of(place: u32) -> u32 {
    place & LINE_BITS
}

/// A place in C.
pub fn c_place(place: u32) -> String {
    match place >> 23 {
        0 => place.to_string(),
        column => format!("OL_P({}, {column})", line_of(place)),
    }
}

/// The column of the innermost statement starting on each line.
pub fn statement_columns(program: &Program) -> BTreeMap<u32, u32> {
    fn walk(v: &serde_json::Value, out: &mut BTreeMap<u32, u32>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(serde_json::Value::Object(loc)) = m.get("Located")
                    && let (Some(line), Some(column)) = (
                        loc.get("line").and_then(|l| l.as_u64()),
                        loc.get("column").and_then(|c| c.as_u64()),
                    )
                {
                    // visited outermost first, so an inner statement on
                    // the same line replaces its enclosing one
                    out.insert(line as u32, column as u32);
                }
                for x in m.values() {
                    walk(x, out);
                }
            }
            serde_json::Value::Array(xs) => {
                for x in xs {
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeMap::new();
    if let Ok(v) = serde_json::to_value(program) {
        walk(&v, &mut out);
    }
    out
}

/// The C tables a typed program's error report reads: each source line
/// (`ol_src_text`, from line 1) and the column of its statement
/// (`ol_src_col`, 0 when no statement starts there).
pub fn source_tables(source: &str, program: &Program) -> String {
    let lines: Vec<&str> = source.lines().collect();
    tables(&lines, &statement_columns(program))
}

/// `source_tables` for a program of several files (modules.rs): their
/// lines one after another, as the program numbers them, and the files'
/// names and first lines (`ol_file_name`, `ol_file_base`), which the
/// report takes a line's file from.
pub fn source_tables_of(mods: &crate::modules::Modules) -> String {
    if let [m] = mods.mods.as_slice() {
        return source_tables(&m.source, &m.program);
    }
    let mut lines: Vec<&str> = Vec::new();
    let mut columns = BTreeMap::new();
    for m in &mods.mods {
        lines.extend(m.source.lines());
        for (line, column) in statement_columns(&m.program) {
            columns.insert(line + m.base, column);
        }
    }
    let mut out = tables(&lines, &columns);
    let n = mods.mods.len();
    let _ = writeln!(out, "#define OL_FILES {n}");
    let _ = writeln!(out, "static const char *const ol_file_name[{n}] = {{");
    for m in &mods.mods {
        let _ = writeln!(out, "    {},", crate::cgen::c_string(&m.shown));
    }
    out.push_str("};\n");
    let _ = write!(out, "static const uint32_t ol_file_base[{n}] = {{");
    for m in &mods.mods {
        let _ = write!(out, " {},", m.base);
    }
    out.push_str(" };\n");
    out
}

fn tables(lines: &[&str], columns: &BTreeMap<u32, u32>) -> String {
    let mut out = String::from("#include <stdint.h>\n");
    let n = lines.len().max(1);
    let _ = writeln!(out, "#define OL_SOURCE_LINES {}", lines.len());
    let _ = writeln!(out, "static const char *const ol_src_text[{n}] = {{");
    for l in lines {
        let _ = writeln!(out, "    {},", crate::cgen::c_string(l));
    }
    out.push_str("};\n");
    let _ = write!(out, "static const uint32_t ol_src_col[{n}] = {{");
    for i in 0..lines.len() {
        if i % 16 == 0 {
            out.push_str("\n   ");
        }
        let _ = write!(
            out,
            " {},",
            columns.get(&(i as u32 + 1)).copied().unwrap_or(0)
        );
    }
    out.push_str("\n};\n");
    out
}
