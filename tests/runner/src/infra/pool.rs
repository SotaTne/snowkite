//! Generic OS-thread worker pool with dynamic work queue and deterministic output ordering.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Execute `items` across up to `jobs` OS worker threads using a shared dynamic
/// work queue, preserving input ordering in the returned `Vec<O>`.
///
/// Each worker thread calls `init_worker` once to build thread-local (`!Send`)
/// state (e.g. a `current_thread` Tokio runtime or HTTP client) and reuses it
/// across all items pulled by that thread.
pub fn run_parallel<I, W, O, Init, Exec>(
    items: &[I],
    jobs: usize,
    init_worker: Init,
    execute: Exec,
) -> Result<Vec<O>, String>
where
    I: Sync,
    O: Send,
    Init: Fn() -> Result<W, String> + Sync,
    Exec: Fn(&mut W, &I) -> O + Sync,
{
    if items.is_empty() {
        return Ok(Vec::new());
    }

    let worker_count = jobs.min(items.len()).max(1);
    let next_idx = AtomicUsize::new(0);
    let mut indexed: Vec<(usize, O)> = Vec::with_capacity(items.len());
    let mut first_error: Option<String> = None;

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let next_ref = &next_idx;
            let init_ref = &init_worker;
            let exec_ref = &execute;
            handles.push(scope.spawn(move || -> Result<Vec<(usize, O)>, String> {
                let mut worker = init_ref()?;
                let mut local = Vec::new();
                loop {
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= items.len() {
                        break;
                    }
                    let out = exec_ref(&mut worker, &items[idx]);
                    local.push((idx, out));
                }
                Ok(local)
            }));
        }

        for handle in handles {
            match handle.join() {
                Ok(Ok(part)) => indexed.extend(part),
                Ok(Err(err)) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
                Err(_) => {
                    if first_error.is_none() {
                        first_error = Some("worker thread panicked".to_string());
                    }
                }
            }
        }
    });

    if let Some(err) = first_error {
        return Err(err);
    }

    indexed.sort_unstable_by_key(|(idx, _)| *idx);
    Ok(indexed.into_iter().map(|(_, out)| out).collect())
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    #[test]
    fn preserves_input_order_with_non_send_worker_state() {
        let items: Vec<usize> = (0..64).collect();
        let outputs = run_parallel(
            &items,
            4,
            || Ok(Rc::new(10usize)),
            |state, &x| x * (**state),
        )
        .unwrap();
        let expected: Vec<usize> = (0..64).map(|x| x * 10).collect();
        assert_eq!(outputs, expected);
    }

    #[test]
    fn empty_input_returns_empty_without_initializing_workers() {
        let out: Vec<usize> = run_parallel::<usize, (), usize, _, _>(
            &[],
            4,
            || Err("should not run".into()),
            |_, _| 0,
        )
        .unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn propagates_worker_init_error() {
        let items = vec![1, 2, 3];
        let err = run_parallel::<usize, (), usize, _, _>(
            &items,
            2,
            || Err("init boom".to_string()),
            |_, &x| x,
        )
        .unwrap_err();
        assert_eq!(err, "init boom");
    }
}
