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
    pub(crate) fn clock_ms(&self) -> u64 {
        self.clock_ms
    }

    pub(crate) fn set_clock_ms(&mut self, now_ms: u64) {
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

    /// Pop the earliest timer with `due_ms <= self.clock_ms`, rescheduling
    /// repeating intervals before returning.
    pub(crate) fn pop_next_due(&mut self) -> Option<DueTimer> {
        self.prune_stale_top();
        let Reverse((due_ms, _)) = *self.heap.peek()?;
        if due_ms > self.clock_ms {
            return None;
        }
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

/// RAII guard restoring `TimerQueue::active_nesting` even when a JS callback throws.
pub(crate) struct NestingGuard {
    timers: TimerQueueHandle,
    prev: u32,
}

impl NestingGuard {
    pub(crate) fn enter(timers: &TimerQueueHandle, nesting: u32) -> Self {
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
    fn orders_by_due_time_and_id_and_skips_cleared_timers() {
        let mut q = TimerQueue::default();
        let late = q.schedule(25.0, false);
        let cancelled = q.schedule(5.0, false);
        let first = q.schedule(0.0, false);
        let second = q.schedule(0.0, false);
        q.clear(cancelled);

        assert_eq!(q.next_delay_ms(), Some(0));
        assert_eq!(q.pop_next_due().map(|d| d.id), Some(first));
        assert_eq!(q.pop_next_due().map(|d| d.id), Some(second));
        assert_eq!(q.pop_next_due(), None);

        assert_eq!(q.next_delay_ms(), Some(25));
        q.set_clock_ms(25);
        assert_eq!(q.pop_next_due().map(|d| d.id), Some(late));
        assert_eq!(q.next_delay_ms(), None);
    }

    #[test]
    fn reschedules_intervals_and_clamps_deep_nesting_to_4ms() {
        let mut q = TimerQueue::default();
        let iv = q.schedule(10.0, true);
        q.set_clock_ms(10);
        let first = q.pop_next_due().unwrap();
        assert_eq!(first.id, iv);
        assert!(first.keep_callback);
        assert_eq!(q.next_delay_ms(), Some(10));

        q.clear(iv);
        assert_eq!(q.next_delay_ms(), None);

        // Nesting > 5 clamps 0ms delay to 4ms per WHATWG HTML spec.
        q.active_nesting = 5;
        let _nested = q.schedule(0.0, false);
        assert_eq!(q.next_delay_ms(), Some(4));
    }
}
