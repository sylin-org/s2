//! Indexed, scoped execution of independent synchronous provider calls.
//! Domain owners keep their own skip, error and receipt semantics.
use std::sync::{Mutex, OnceLock};

/// Each slot has a result even after a panic or cancellation. The cancellation
/// predicate is checked before claiming each new item, never during dispatch.
pub fn indexed_map<T: Send, R: Send + Sync>(
    items: Vec<T>,
    limit: usize,
    cancelled: impl Fn() -> bool + Sync,
    work: impl Fn(T) -> R + Sync,
) -> Vec<Result<R, &'static str>> {
    let count = items.len();
    let queue = Mutex::new(items.into_iter().enumerate());
    let slots: Vec<_> = (0..count).map(|_| OnceLock::new()).collect();
    let worker = || loop {
        let item = {
            let mut pending = queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cancelled() {
                break;
            }
            pending.next()
        };
        let Some((index, item)) = item else {
            break;
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(item)))
            .map_err(|_| "worker panicked");
        let _ = slots[index].set(result);
    };
    std::thread::scope(|scope| {
        for _ in 1..count.min(limit.max(1)) {
            if std::thread::Builder::new()
                .spawn_scoped(scope, worker)
                .is_err()
            {
                break;
            }
        }
        worker();
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or(Err("cancelled before dispatch"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    #[test]
    fn indexed_outcomes_survive_failure_cancellation_and_nesting() {
        let stop = AtomicBool::new(false);
        let jobs = indexed_map(
            vec![0, 1, 2, 3],
            1,
            || stop.load(Ordering::Acquire),
            |i| match i {
                0 => panic!("fixture"),
                1 => {
                    stop.store(true, Ordering::Release);
                    i
                }
                _ => unreachable!(),
            },
        );
        assert_eq!(
            jobs,
            vec![
                Err("worker panicked"),
                Ok(1),
                Err("cancelled before dispatch"),
                Err("cancelled before dispatch")
            ]
        );
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let jobs = indexed_map(
            (0..30).collect(),
            3,
            || false,
            |i| {
                let n = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(n, Ordering::SeqCst);
                let inner = indexed_map(vec![i], 1, || false, |j| j);
                active.fetch_sub(1, Ordering::SeqCst);
                inner[0].unwrap()
            },
        );
        assert!((1..=3).contains(&peak.load(Ordering::Acquire)));
        assert_eq!(jobs, (0..30).map(Ok).collect::<Vec<_>>());
    }
}
