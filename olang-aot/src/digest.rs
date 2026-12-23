//! 128-bit digests of values and texts, for telling whether what a kept
//! result was made from is the same. They are compared only by the
//! compiler that made them (kept.rs), so they may differ between builds of
//! it.

use std::fmt::{self, Debug, Write as _};
use std::hash::Hasher;
use std::io;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Digest([u8; 16]);

impl Digest {
    /// Of a value, by its whole `Debug` text. The kinds asked about derive
    /// `Debug`, so nothing in them is left out.
    pub(crate) fn of(value: &(impl Debug + ?Sized)) -> Digest {
        let mut digester = Digester::new();
        let _ = write!(digester, "{value:?}");
        digester.finish()
    }

    pub(crate) fn of_bytes(bytes: &[u8]) -> Digest {
        let mut digester = Digester::new();
        digester.add(bytes);
        digester.finish()
    }

    pub(crate) fn bytes(&self) -> [u8; 16] {
        self.0
    }

    pub(crate) fn from_bytes(bytes: [u8; 16]) -> Digest {
        Digest(bytes)
    }

    /// As a file name.
    pub(crate) fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Takes bytes in pieces. Where they are cut does not count: the two
/// hashes see one stream.
pub(crate) struct Digester {
    halves: [std::hash::DefaultHasher; 2],
}

impl Digester {
    pub(crate) fn new() -> Digester {
        let mut halves = [
            std::hash::DefaultHasher::new(),
            std::hash::DefaultHasher::new(),
        ];
        halves[1].write(b"the other half");
        Digester { halves }
    }

    pub(crate) fn add(&mut self, bytes: &[u8]) {
        self.halves.iter_mut().for_each(|half| half.write(bytes));
    }

    pub(crate) fn finish(&self) -> Digest {
        let mut out = [0; 16];
        for (bytes, half) in out.as_chunks_mut::<8>().0.iter_mut().zip(&self.halves) {
            *bytes = half.finish().to_le_bytes();
        }
        Digest(out)
    }
}

impl fmt::Write for Digester {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.add(text.as_bytes());
        Ok(())
    }
}

impl io::Write for Digester {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.add(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_is_of_the_bytes_however_they_come() {
        let text = b"a module's C is good while what it was made from is the same";
        for size in [1, 3, 7, 8, 64] {
            let mut digester = Digester::new();
            text.chunks(size).for_each(|part| digester.add(part));
            assert_eq!(digester.finish(), Digest::of_bytes(text));
        }
        assert_ne!(Digest::of_bytes(text), Digest::of_bytes(&text[1..]));
    }
}
