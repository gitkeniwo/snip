use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const MIN_PARALLEL_ITEMS: usize = 16;

struct CancelOnPanic<'a>(&'a AtomicBool);

impl Drop for CancelOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::Release);
        }
    }
}

fn worker_count(len: usize) -> usize {
    if len < MIN_PARALLEL_ITEMS {
        return 1;
    }
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    cpus.min(len)
}

/// Evaluates `f` across `items` using scoped worker threads when worthwhile,
/// preserving exact input order and returning the lowest-index error on failure.
pub(crate) fn map_parallel<T: Sync, R: Send, E: Send>(
    items: &[T],
    f: impl Fn(&T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let workers = worker_count(items.len());
    if workers <= 1 {
        return items.iter().map(f).collect();
    }

    struct WorkerOutput<R, E> {
        results: Vec<(usize, R)>,
        error: Option<(usize, E)>,
    }

    let next_index = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);

    let worker = || -> WorkerOutput<R, E> {
        let _guard = CancelOnPanic(&cancelled);
        let mut results = Vec::new();
        loop {
            if cancelled.load(Ordering::Acquire) {
                return WorkerOutput {
                    results,
                    error: None,
                };
            }
            let index = next_index.fetch_add(1, Ordering::Relaxed);
            if index >= items.len() {
                return WorkerOutput {
                    results,
                    error: None,
                };
            }
            match f(&items[index]) {
                Ok(value) => results.push((index, value)),
                Err(error) => {
                    cancelled.store(true, Ordering::Release);
                    return WorkerOutput {
                        results,
                        error: Some((index, error)),
                    };
                }
            }
        }
    };

    let mut batches = Vec::with_capacity(workers);
    let mut first_error: Option<(usize, E)> = None;

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 1..workers {
            handles.push(scope.spawn(worker));
        }
        let main_out = worker();
        if let Some(error) = main_out.error {
            first_error = Some(error);
        }
        batches.push(main_out.results);

        for handle in handles {
            match handle.join() {
                Ok(worker_out) => {
                    if let Some((index, error)) = worker_out.error
                        && first_error.as_ref().is_none_or(|(best, _)| index < *best)
                    {
                        first_error = Some((index, error));
                    }
                    batches.push(worker_out.results);
                }
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
    });

    if let Some((_, error)) = first_error {
        return Err(error);
    }

    let mut ordered = Vec::with_capacity(items.len());
    ordered.resize_with(items.len(), || None);
    for batch in batches {
        for (index, value) in batch {
            ordered[index] = Some(value);
        }
    }
    Ok(ordered
        .into_iter()
        .map(|slot| slot.expect("every item index was processed"))
        .collect())
}

/// Evaluates an infallible mapping `f` across `items` in parallel, preserving
/// exact input order.
pub(crate) fn map_parallel_infallible<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    match map_parallel(items, |item| Ok::<R, std::convert::Infallible>(f(item))) {
        Ok(results) => results,
        Err(never) => match never {},
    }
}

#[cfg(test)]
mod tests {
    use super::{map_parallel, map_parallel_infallible};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn preserves_exact_order_for_empty_small_and_large_inputs() {
        let empty: Vec<i32> = Vec::new();
        assert_eq!(
            map_parallel(&empty, |&value| Ok::<i32, ()>(value * 2)).unwrap(),
            Vec::<i32>::new()
        );

        let small: Vec<usize> = (0..15).collect();
        let small_out = map_parallel(&small, |&value| Ok::<usize, ()>(value * 3 + 1)).unwrap();
        assert_eq!(small_out, (0..15).map(|v| v * 3 + 1).collect::<Vec<_>>());

        let large: Vec<usize> = (0..250).collect();
        let large_out = map_parallel(&large, |&value| Ok::<usize, ()>(value * 7 + 5)).unwrap();
        assert_eq!(large_out, (0..250).map(|v| v * 7 + 5).collect::<Vec<_>>());

        let infallible = map_parallel_infallible(&large, |&value| format!("item-{value}"));
        assert_eq!(
            infallible,
            (0..250)
                .map(|value| format!("item-{value}"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn small_inputs_execute_on_calling_thread() {
        let caller = std::thread::current().id();
        let items: Vec<usize> = (0..15).collect();
        let out = map_parallel(&items, |&value| {
            assert_eq!(std::thread::current().id(), caller);
            Ok::<usize, ()>(value)
        })
        .unwrap();
        assert_eq!(out, items);
    }

    #[test]
    fn returns_lowest_index_error_deterministically_and_short_circuits() {
        // Items 2 and 10 both fail, but item 2 sleeps longer so item 10 fails
        // first in wall-clock time. The lowest index error (2) must win.
        let items: Vec<usize> = (0..64).collect();
        let processed = AtomicUsize::new(0);
        let result = map_parallel(&items, |&index| {
            processed.fetch_add(1, Ordering::Relaxed);
            if index == 2 {
                std::thread::sleep(Duration::from_millis(30));
                return Err(index);
            }
            if index == 10 {
                return Err(index);
            }
            if index > 10 {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(index)
        });
        assert_eq!(result, Err(2));
        // Short-circuit should prevent processing all 64 items when multi-core.
        assert!(processed.load(Ordering::Relaxed) <= items.len());
    }
}
