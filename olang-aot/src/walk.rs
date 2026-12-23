//! Questions about a piece of the syntax tree that its JSON answers: which
//! names are written in it, whether it holds a `use`. The JSON is written
//! to a reader of its strings and kept nowhere, so a walk reaches all of
//! the tree without a list of its kinds kept here, and costs no copy.

use std::collections::HashMap;
use std::io::{self, Write};

/// What can be walked: the syntax tree, or any part of it. (serde is no
/// dependency of this crate; serde_json's `to_writer` is the way in.)
pub(crate) trait Tree {
    fn write(&self, to: &mut dyn Write);
}

macro_rules! trees {
    ($($kind:ty),*) => {
        $(impl Tree for $kind {
            fn write(&self, to: &mut dyn Write) {
                serde_json::to_writer(to, self).expect("a syntax tree serializes");
            }
        })*
    };
}

trees!(
    olang::ast::Expr,
    olang::ast::Statement,
    olang::ast::TypeAnnotation
);

impl<T: Tree> Tree for Box<T> {
    fn write(&self, to: &mut dyn Write) {
        (**self).write(to);
    }
}

/// A writer of JSON that gives `found` each string in it, keys included,
/// as written: one with an escape in it (no name has one) keeps it.
struct Strings<F> {
    found: F,
    text: Vec<u8>,
    inside: bool,
    escaped: bool,
}

impl<F: FnMut(&[u8])> Write for Strings<F> {
    fn write(&mut self, json: &[u8]) -> io::Result<usize> {
        let mut rest = json;
        while !rest.is_empty() {
            if self.escaped {
                self.text.push(rest[0]);
                self.escaped = false;
                rest = &rest[1..];
                continue;
            }
            let stops = |b: &u8| *b == b'"' || (self.inside && *b == b'\\');
            let end = rest.iter().position(stops).unwrap_or(rest.len());
            if self.inside {
                self.text.extend_from_slice(&rest[..end]);
            }
            match rest.get(end) {
                Some(b'"') if self.inside => {
                    (self.found)(&self.text);
                    self.inside = false;
                }
                Some(b'"') => {
                    self.text.clear();
                    self.inside = true;
                }
                Some(_) => {
                    self.text.push(b'\\');
                    self.escaped = true;
                }
                None => {}
            }
            rest = rest.get(end + 1..).unwrap_or_default();
        }
        Ok(json.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn strings(tree: &impl Tree, found: impl FnMut(&[u8])) {
    tree.write(&mut Strings {
        found,
        text: Vec::new(),
        inside: false,
        escaped: false,
    });
}

/// How often each name is written in `tree`: its JSON's keys and strings.
pub(crate) fn name_counts(tree: &impl Tree) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    strings(tree, |word| {
        let Ok(word) = std::str::from_utf8(word) else {
            return;
        };
        match counts.get_mut(word) {
            Some(count) => *count += 1,
            None => {
                counts.insert(word.to_string(), 1);
            }
        }
    });
    counts
}

/// Every name written in `tree`, and other words of its JSON.
pub(crate) fn names(tree: &impl Tree) -> Vec<String> {
    let mut names: Vec<String> = name_counts(tree).into_keys().collect();
    names.sort_unstable();
    names
}

/// Whether `name` is a key or a string of `tree`'s JSON.
pub(crate) fn mentions(tree: &impl Tree, name: &str) -> bool {
    let mut found = false;
    strings(tree, |word| found |= word == name.as_bytes());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_found_however_they_are_written() {
        let json = br#"{"At":{"name":"x","text":"a \"x\" \\","n":[1,"x"]}}"#;
        for size in [1, 2, 3, json.len()] {
            let mut found = Vec::new();
            let mut strings = Strings {
                found: |word: &[u8]| found.push(String::from_utf8(word.to_vec()).unwrap()),
                text: Vec::new(),
                inside: false,
                escaped: false,
            };
            json.chunks(size)
                .for_each(|part| strings.write_all(part).unwrap());
            assert_eq!(
                found,
                ["At", "name", "x", "text", r#"a \"x\" \\"#, "n", "x"]
            );
        }
    }
}
