//! Where a build's time goes: `OLANG_AOT_TIMES=1` prints each phase as it
//! ends, with the milliseconds since the build began at which it started
//! and ended (phases that run side by side overlap).

use std::sync::OnceLock;
use std::time::Instant;

static BEGAN: OnceLock<Option<Instant>> = OnceLock::new();

/// A phase that ends when this is dropped.
pub(crate) struct Phase {
    name: &'static str,
    began: Instant,
    started: Instant,
}

/// Start the phase `name`; keep what it answers until the phase ends.
pub(crate) fn phase(name: &'static str) -> Option<Phase> {
    let began = *BEGAN.get_or_init(|| std::env::var_os("OLANG_AOT_TIMES").map(|_| Instant::now()));
    began.map(|began| Phase {
        name,
        began,
        started: Instant::now(),
    })
}

/// Say `text` beside the phases.
pub(crate) fn note(text: impl FnOnce() -> String) {
    if BEGAN.get().is_some_and(Option::is_some) {
        eprintln!("note: {}", text());
    }
}

impl Drop for Phase {
    fn drop(&mut self) {
        let start = self.started.duration_since(self.began).as_millis();
        let end = self.began.elapsed().as_millis();
        eprintln!(
            "time: {:>6} ms  {:>6}..{:<6} {}",
            end - start,
            start,
            end,
            self.name
        );
    }
}
