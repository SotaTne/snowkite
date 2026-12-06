//! Rust-owned WHATWG HTML timer scheduler (`setTimeout` / `setInterval`).
//!
//! Keeping the clock, priority queue, nesting clamp, and cancellation state in
//! Rust gives O(1) `next_delay_ms` checks without entering V8 and keeps a single
//! source of truth for the host event loop.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::rc::Rc;

const MAX_UNCLAMPED_NESTING: u32 = 5;
const MIN_NESTED_DELAY_MS: u64 = 4;

/// Shared single-threaded handle stored on both [`crate::JsRuntime`] and the
/// V8 isolate slot so host callbacks can register/cancel timers without `unsafe`.
pub(crate) type TimerQueueHandle = Rc<RefCell<TimerQueue>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimerEntry {
    due_ms: u64,
    interval_ms: Option<u64>,
    nesting: u32,
}

/// A timer popped for immediate execution by the host event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DueTimer {
    pub id: u32,
    /// `true` for `setInterval` (keep callback in JS map), `false` for `setTimeout`.
    pub keep_callback: bool,
    pub nesting: u32,
}

/// Priority-queue timer scheduler with a monotonic virtual millisecond clock.
#[derive(Debug)]
pub(crate) struct TimerQueue {
    clock_ms: u64,
    next_id: u32,
    active_nesting: u32,
    entries: HashMap<u32, TimerEntry>,
    /// Min-heap of `(due_ms, id)` for earliest-deadline-first, FIFO tie-breaking.
    heap: BinaryHeap<Reverse<(u64, u32)>>,
}

impl Default for TimerQueue {
    fn default() -> Self {
        Self {
            clock_ms: 0,
            next_id: 1,
            active_nesting: 0,
            entries: HashMap::new(),
            heap: BinaryHeap::new(),
        }
    }
}

impl TimerQueue {
    fn set_clock_ms(&mut self, now_ms: u64) {
        if now_ms > self.clock_ms {
            self.clock_ms = now_ms;
        }
    }

    /// Schedule a one-shot (`repeat = false`) or repeating (`repeat = true`) timer
    /// relative to `self.clock_ms`, returning its positive timer ID.
    pub(crate) fn schedule(&mut self, raw_delay_ms: f64, repeat: bool) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let nesting = self.active_nesting.saturating_add(1);
        let delay = normalize_delay_ms(raw_delay_ms, nesting);
        let due_ms = self.clock_ms.saturating_add(delay);

        self.entries.insert(
            id,
            TimerEntry {
                due_ms,
                interval_ms: repeat.then_some(delay),
                nesting,
            },
        );
        self.heap.push(Reverse((due_ms, id)));
        id
    }

    /// Cancel a timer by ID (no-op if unknown or already fired).
    pub(crate) fn clear(&mut self, id: u32) {
        self.entries.remove(&id);
    }

    /// Remaining milliseconds until the earliest live timer, or `None` if idle.
    pub(crate) fn next_delay_ms(&mut self) -> Option<u64> {
        self.prune_stale_top();
        let Reverse((due_ms, _)) = self.heap.peek()?;
        Some(due_ms.saturating_sub(self.clock_ms))
    }

    /// Pop the earliest timer with `due_ms <= end_ms`, advancing `self.clock_ms`
    /// to its `due_ms` and rescheduling repeating intervals before returning.
    fn pop_next_due_before(&mut self, end_ms: u64) -> Option<DueTimer> {
        self.prune_stale_top();
        let Reverse((due_ms, _)) = *self.heap.peek()?;
        if due_ms > end_ms {
            return None;
        }
        self.set_clock_ms(due_ms);
        let Reverse((_, id)) = self.heap.pop()?;
        let entry = self.entries.get_mut(&id)?;
        let nesting = entry.nesting;

        if let Some(interval) = entry.interval_ms {
            let next_due = self.clock_ms.saturating_add(interval);
            entry.due_ms = next_due;
            self.heap.push(Reverse((next_due, id)));
            Some(DueTimer {
                id,
                keep_callback: true,
                nesting,
            })
        } else {
            self.entries.remove(&id);
            Some(DueTimer {
                id,
                keep_callback: false,
                nesting,
            })
        }
    }

    fn prune_stale_top(&mut self) {
        while let Some(&Reverse((due_ms, id))) = self.heap.peek() {
            match self.entries.get(&id) {
                Some(entry) if entry.due_ms == due_ms => break,
                _ => {
                    self.heap.pop();
                }
            }
        }
    }
}

/// Deterministically advance `timers` by `delta_ms`, invoking `on_due` for each
/// due timer (up to `max_tasks`) while maintaining HTML timer nesting depth.
pub(crate) fn advance<E>(
    timers: &TimerQueueHandle,
    delta_ms: u64,
    max_tasks: usize,
    mut on_due: impl FnMut(DueTimer) -> Result<(), E>,
) -> Result<usize, E> {
    let end_ms = timers.borrow().clock_ms.saturating_add(delta_ms);
    let mut fired = 0;

    while fired < max_tasks {
        let Some(due) = timers.borrow_mut().pop_next_due_before(end_ms) else {
            break;
        };
        let _nesting = NestingGuard::enter(timers, due.nesting);
        on_due(due)?;
        fired += 1;
    }

    timers.borrow_mut().set_clock_ms(end_ms);
    Ok(fired)
}

/// RAII guard restoring `TimerQueue::active_nesting` even when a callback throws.
struct NestingGuard {
    timers: TimerQueueHandle,
    prev: u32,
}

impl NestingGuard {
    fn enter(timers: &TimerQueueHandle, nesting: u32) -> Self {
        let prev = {
            let mut q = timers.borrow_mut();
            let prev = q.active_nesting;
            q.active_nesting = nesting;
            prev
        };
        Self {
            timers: Rc::clone(timers),
            prev,
        }
    }
}

impl Drop for NestingGuard {
    fn drop(&mut self) {
        self.timers.borrow_mut().active_nesting = self.prev;
    }
}

fn normalize_delay_ms(raw: f64, nesting: u32) -> u64 {
    let clamped = if raw.is_finite() && raw > 0.0 {
        raw.trunc() as u64
    } else {
        0
    };
    if nesting > MAX_UNCLAMPED_NESTING && clamped < MIN_NESTED_DELAY_MS {
        MIN_NESTED_DELAY_MS
    } else {
        clamped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_orders_timers_skips_cleared_and_respects_max_tasks() {
        let timers = Rc::new(RefCell::new(TimerQueue::default()));
        let (late, first, second) = {
            let mut q = timers.borrow_mut();
            let late = q.schedule(25.0, false);
            let cancelled = q.schedule(5.0, false);
            let first = q.schedule(0.0, false);
            let second = q.schedule(0.0, false);
            q.clear(cancelled);
            (late, first, second)
        };

        let mut seen = Vec::new();
        let fired = advance::<()>(&timers, 0, 10, |due| {
            seen.push(due.id);
            Ok(())
        })
        .unwrap();
        assert_eq!(fired, 2);
        assert_eq!(seen, vec![first, second]);
        assert_eq!(timers.borrow_mut().next_delay_ms(), Some(25));

        let fired = advance::<()>(&timers, 25, 10, |due| {
            seen.push(due.id);
            Ok(())
        })
        .unwrap();
        assert_eq!(fired, 1);
        assert_eq!(seen, vec![first, second, late]);
        assert_eq!(timers.borrow_mut().next_delay_ms(), None);

        // Runaway interval is bounded by max_tasks.
        timers.borrow_mut().schedule(1.0, true);
        let capped = advance::<()>(&timers, 100, 3, |_| Ok(())).unwrap();
        assert_eq!(capped, 3);
    }

    #[test]
    fn advance_reschedules_intervals_clamps_deep_nesting_and_restores_on_err() {
        let timers = Rc::new(RefCell::new(TimerQueue::default()));
        let iv = timers.borrow_mut().schedule(10.0, true);

        let mut ticks = 0;
        let fired = advance::<()>(&timers, 30, 10, |due| {
            assert_eq!(due.id, iv);
            assert!(due.keep_callback);
            ticks += 1;
            if ticks == 2 {
                timers.borrow_mut().clear(iv);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(fired, 2);
        assert_eq!(timers.borrow_mut().next_delay_ms(), None);

        // Callback error restores active_nesting to 0 via NestingGuard.
        timers.borrow_mut().schedule(0.0, false);
        let err = advance::<&str>(&timers, 0, 10, |_| Err("boom"));
        assert_eq!(err, Err("boom"));
        assert_eq!(timers.borrow().active_nesting, 0);

        // Nesting > 5 clamps 0ms delay to 4ms per WHATWG HTML spec.
        timers.borrow_mut().active_nesting = 5;
        timers.borrow_mut().schedule(0.0, false);
        assert_eq!(timers.borrow_mut().next_delay_ms(), Some(4));
    }
}
