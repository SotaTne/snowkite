//! Rust-owned WHATWG HTML timer scheduler (`setTimeout` / `setInterval`).
//!
//! Keeping the clock, priority queue, nesting clamp, and cancellation state in
//! Rust gives O(1) `next_delay_ms` checks without entering V8 and keeps a single
//! source of truth for the host event loop.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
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

/// Ordered timer scheduler with a monotonic virtual millisecond clock.
#[derive(Debug)]
pub(crate) struct TimerQueue {
    clock_ms: u64,
    next_id: u32,
    active_nesting: u32,
    entries: HashMap<u32, TimerEntry>,
    /// Ordered `(due_ms, id)` set for earliest-deadline-first, FIFO tie-breaking,
    /// and immediate O(log N) removal on `clear()` (no stale entries on debounce loops).
    ordered: BTreeSet<(u64, u32)>,
}

impl Default for TimerQueue {
    fn default() -> Self {
        Self {
            clock_ms: 0,
            next_id: 1,
            active_nesting: 0,
            entries: HashMap::new(),
            ordered: BTreeSet::new(),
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
        self.ordered.insert((due_ms, id));
        id
    }

    /// Cancel a timer by ID immediately (no-op if unknown or already fired).
    pub(crate) fn clear(&mut self, id: u32) {
        if let Some(entry) = self.entries.remove(&id) {
            self.ordered.remove(&(entry.due_ms, id));
        }
    }

    /// Remaining milliseconds until the earliest live timer, or `None` if idle.
    pub(crate) fn next_delay_ms(&self) -> Option<u64> {
        let &(due_ms, _) = self.ordered.first()?;
        Some(due_ms.saturating_sub(self.clock_ms))
    }

    /// Pop the earliest timer with `due_ms <= end_ms`, advancing `self.clock_ms`
    /// to its `due_ms` and rescheduling repeating intervals before returning.
    fn pop_next_due_before(&mut self, end_ms: u64) -> Option<DueTimer> {
        let &(due_ms, _) = self.ordered.first()?;
        if due_ms > end_ms {
            return None;
        }
        let (_, id) = self.ordered.pop_first()?;
        self.set_clock_ms(due_ms);

        let entry = self.entries.get_mut(&id)?;
        let nesting = entry.nesting;

        if let Some(interval) = entry.interval_ms {
            let next_due = self.clock_ms.saturating_add(interval);
            entry.due_ms = next_due;
            self.ordered.insert((next_due, id));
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

impl crate::isolate::JsRuntime {
    /// Return the remaining delay in milliseconds until the earliest pending timer,
    /// or `None` if idle (pure Rust O(1) check, never enters V8).
    pub fn next_timer_delay_ms(&self) -> Option<u64> {
        self.timers().borrow().next_delay_ms()
    }

    /// Deterministically advance this runtime's virtual timer clock by `delta_ms`,
    /// firing due timers in HTML order (flushing V8 microtasks between each
    /// macrotask) up to `max_tasks` callbacks.
    pub fn advance_timers(
        &mut self,
        delta_ms: u64,
        max_tasks: usize,
    ) -> Result<usize, crate::error::EvalError> {
        let timers = self.timers().clone();
        advance(&timers, delta_ms, max_tasks, |due| {
            self.hooks().invoke_timer(due.id, due.keep_callback)
        })
    }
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
        assert_eq!(timers.borrow().next_delay_ms(), Some(25));
        assert_eq!(timers.borrow().ordered.len(), 1);

        let fired = advance::<()>(&timers, 25, 10, |due| {
            seen.push(due.id);
            Ok(())
        })
        .unwrap();
        assert_eq!(fired, 1);
        assert_eq!(seen, vec![first, second, late]);
        assert_eq!(timers.borrow().next_delay_ms(), None);
        assert!(timers.borrow().ordered.is_empty());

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
        assert_eq!(timers.borrow().next_delay_ms(), None);
        assert!(timers.borrow().ordered.is_empty());

        // Callback error restores active_nesting to 0 via NestingGuard.
        timers.borrow_mut().schedule(0.0, false);
        let err = advance::<&str>(&timers, 0, 10, |_| Err("boom"));
        assert_eq!(err, Err("boom"));
        assert_eq!(timers.borrow().active_nesting, 0);

        // Nesting > 5 clamps 0ms delay to 4ms per WHATWG HTML spec.
        timers.borrow_mut().active_nesting = 5;
        timers.borrow_mut().schedule(0.0, false);
        assert_eq!(timers.borrow().next_delay_ms(), Some(4));
    }

    #[test]
    fn dom_shim_timers_respect_delay_order_clear_intervals_and_microtasks() {
        let dom = crate::DomHandle::new("<html><body></body></html>", "https://timers.test/");
        let mut rt = crate::JsRuntime::with_dom_shim(dom).unwrap();

        rt.eval_to_string(
            r#"
            globalThis.events = [];
            const cancelled = setTimeout(() => events.push("cancelled"), 5);
            clearTimeout(cancelled);

            setTimeout((label) => {
                events.push(label);
                Promise.resolve().then(() => events.push("micro-after-t1"));
            }, 0, "t1");
            setTimeout(() => events.push("t2"), 0);
            setTimeout(() => events.push("late"), 25);

            let ticks = 0;
            const iv = setInterval(() => {
                ticks += 1;
                events.push("iv-" + ticks);
                if (ticks === 2) clearInterval(iv);
            }, 10);
            "#,
        )
        .unwrap();

        assert_eq!(rt.next_timer_delay_ms(), Some(0));
        let fired = rt.advance_timers(50, 100).unwrap();
        assert_eq!(fired, 5);
        assert_eq!(rt.next_timer_delay_ms(), None);
        assert_eq!(
            rt.eval_to_string("events.join('|')").unwrap(),
            "t1|micro-after-t1|t2|iv-1|iv-2|late"
        );
    }
}
