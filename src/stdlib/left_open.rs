//! What a program has started and not ended: child processes, terminals,
//! folder watches, terminal screens and tasks. `olang memory run` lists
//! them as the program ends, and `olang test` names those a test file left
//! behind.
//!
//! It is what the registries hold, so it says what is open, and nothing of
//! whether that is a mistake: a program may well end with a worker still
//! waiting for work.

use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How long what is ending is given to end before it is said to be open.
pub const GRACE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Process,
    Terminal,
    Watch,
    Screen,
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Open {
    pub kind: Kind,
    /// Its registry's number for it, or a task's own.
    id: i64,
    /// Which one: a program and its pid, a folder, a size.
    what: String,
}

impl std::fmt::Display for Open {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = &self.what;
        match self.kind {
            Kind::Process => write!(f, "process {what}, still running"),
            Kind::Terminal => write!(f, "terminal {what}, not closed with pty.close"),
            Kind::Watch => write!(f, "watch on {what}, not closed with fs.watch_close"),
            Kind::Screen => write!(f, "screen {what}, not freed with vt.free"),
            Kind::Task => write!(f, "task {what}, still running"),
        }
    }
}

/// Everything open now, by kind and then in a fixed order.
pub fn list() -> Vec<Open> {
    let of = |kind: Kind, rows: Vec<(i64, String)>| {
        let mut rows: Vec<Open> = rows
            .into_iter()
            .map(|(id, what)| Open { kind, id, what })
            .collect();
        rows.sort_by(|a, b| a.what.cmp(&b.what).then(a.id.cmp(&b.id)));
        rows
    };
    let mut out = of(Kind::Process, super::proc::running());
    out.extend(of(Kind::Terminal, super::pty::open()));
    out.extend(of(Kind::Watch, super::fs_watch::open()));
    out.extend(of(Kind::Screen, super::vt::open()));
    out.extend(of(Kind::Task, running_tasks()));
    out
}

/// The tasks whose threads are running, by their number: those whose
/// handle was dropped too, which the registry of tasks no longer knows.
fn running_tasks() -> Vec<(i64, String)> {
    crate::memory::tasks()
        .into_iter()
        .filter_map(|t| {
            let id = t.name.strip_prefix("olang-spawn-")?.parse().ok()?;
            Some((id, t.name))
        })
        .collect()
}

/// What is open now and was not in `before`. A process just killed or a
/// task just told to stop takes a moment to end, so what is left is looked
/// at again for up to `grace`.
pub fn since(before: &[Open], grace: Duration) -> Vec<Open> {
    let before: HashSet<&Open> = before.iter().collect();
    let deadline = Instant::now() + grace;
    loop {
        let left: Vec<Open> = list().into_iter().filter(|o| !before.contains(o)).collect();
        let ending = |o: &Open| matches!(o.kind, Kind::Process | Kind::Task);
        if !left.iter().any(ending) || Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
