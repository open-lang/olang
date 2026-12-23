//! Work shared between a few threads, its results in the order of the
//! work, so what a build writes never depends on which thread was first.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A thread's stack: the parser and the generators recurse as deep as the
/// program nests, and a thread's usual 2 MB is less than the main
/// thread's. Only the pages touched are ever real.
pub(crate) const STACK: usize = 256 << 20;

/// `work` done for each of `items`, at most `jobs` at once.
pub(crate) fn in_order<T: Sync, R: Send>(
    jobs: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let threads = jobs.min(items.len());
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            std::thread::Builder::new()
                .stack_size(STACK)
                .spawn_scoped(scope, || {
                    while let Some(item) = {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        items.get(k).map(|item| (k, item))
                    } {
                        let result = work(item.1);
                        *results[item.0].lock().unwrap() = Some(result);
                    }
                })
                .expect("a thread starts");
        }
    });
    results
        .into_iter()
        .map(|r| r.into_inner().unwrap().expect("every item is done"))
        .collect()
}
