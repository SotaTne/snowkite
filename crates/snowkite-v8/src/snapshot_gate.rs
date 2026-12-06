//! Process-wide concurrency gate enforcing V8's single-`ReadOnlyHeap` invariant.
//!
//! V8 shares a single `ReadOnlyHeap` across all live isolates in the default
//! `IsolateGroup`. Live isolates booted from the same snapshot run in full
//! parallelism; isolates booted from different snapshots (or a `SnapshotCreator`)
//! must not overlap in lifetime within the same OS process.
//!
//! This module is pure Rust (zero V8 FFI) so its state-transition matrix can be
//! tested deterministically in isolation.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::{Condvar, Mutex};

use crate::snapshot::DOM_SHIM_SNAPSHOT;

/// Identifies which V8 Startup Snapshot an isolate was booted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotKey {
    /// V8's built-in default snapshot (`JsRuntime::new`).
    Default,
    /// The build-time [`DOM_SHIM_SNAPSHOT`] (`JsRuntime::with_dom_shim*`).
    DomShim,
    /// An arbitrary caller-supplied snapshot blob identified by its content hash.
    Custom(u64),
}

impl SnapshotKey {
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        if bytes.len() == DOM_SHIM_SNAPSHOT.len()
            && (std::ptr::eq(bytes.as_ptr(), DOM_SHIM_SNAPSHOT.as_ptr())
                || bytes == DOM_SHIM_SNAPSHOT)
        {
            Self::DomShim
        } else {
            Self::Custom(fnv1a_64(bytes))
        }
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateState {
    Idle,
    Isolates { key: SnapshotKey, active: usize },
    CreatingSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThreadHeld {
    None,
    Isolates { key: SnapshotKey, count: usize },
    CreatingSnapshot,
}

thread_local! {
    /// Tracks what this thread currently holds so incompatible same-thread
    /// nesting fails fast instead of deadlocking on the gate `Condvar`.
    static THREAD_HELD: Cell<ThreadHeld> = const { Cell::new(ThreadHeld::None) };
}

/// Process-wide coordinator enforcing V8's single-`ReadOnlyHeap` invariant.
struct SnapshotGate {
    state: Mutex<GateState>,
    cvar: Condvar,
}

impl SnapshotGate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(GateState::Idle),
            cvar: Condvar::new(),
        }
    }

    fn acquire_isolate(&self, key: SnapshotKey) -> IsolateGuard<'_> {
        THREAD_HELD.with(|cell| match cell.get() {
            ThreadHeld::None => {}
            ThreadHeld::Isolates { key: held_key, .. } => {
                assert_eq!(
                    held_key, key,
                    "cannot create a JsRuntime with snapshot {key:?} on a thread that already holds a live JsRuntime with {held_key:?} (drop the existing JsRuntime first to avoid V8 ReadOnlyHeap conflict / deadlock)"
                );
            }
            ThreadHeld::CreatingSnapshot => {
                panic!(
                    "cannot create a JsRuntime ({key:?}) on a thread that is currently running create_js_snapshot"
                );
            }
        });

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match *state {
                GateState::Idle => {
                    *state = GateState::Isolates { key, active: 1 };
                    break;
                }
                GateState::Isolates {
                    key: active_key,
                    active,
                } if active_key == key => {
                    *state = GateState::Isolates {
                        key: active_key,
                        active: active + 1,
                    };
                    break;
                }
                GateState::Isolates { .. } | GateState::CreatingSnapshot => {
                    state = self.cvar.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        drop(state);

        THREAD_HELD.with(|cell| match cell.get() {
            ThreadHeld::Isolates { key: k, count } => {
                debug_assert_eq!(k, key);
                cell.set(ThreadHeld::Isolates {
                    key: k,
                    count: count + 1,
                });
            }
            ThreadHeld::None => cell.set(ThreadHeld::Isolates { key, count: 1 }),
            ThreadHeld::CreatingSnapshot => unreachable!(),
        });

        IsolateGuard {
            gate: self,
            key,
            _not_send: PhantomData,
        }
    }

    fn acquire_creator(&self) -> CreatorGuard<'_> {
        THREAD_HELD.with(|cell| match cell.get() {
            ThreadHeld::None => {}
            ThreadHeld::Isolates { key: held_key, .. } => {
                panic!(
                    "cannot call create_js_snapshot on a thread that holds a live JsRuntime ({held_key:?}); drop the JsRuntime first or generate snapshots at build time"
                );
            }
            ThreadHeld::CreatingSnapshot => {
                panic!("cannot nest create_js_snapshot on the same thread");
            }
        });

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while *state != GateState::Idle {
            state = self.cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        *state = GateState::CreatingSnapshot;
        drop(state);

        THREAD_HELD.with(|cell| cell.set(ThreadHeld::CreatingSnapshot));

        CreatorGuard {
            gate: self,
            _not_send: PhantomData,
        }
    }
}

static SNAPSHOT_GATE: SnapshotGate = SnapshotGate::new();

/// RAII token held by a live [`crate::JsRuntime`] for the lifetime of its V8 isolate.
///
/// `!Send` via `PhantomData<*const ()>` so `THREAD_HELD` is always updated on
/// the same thread that acquired the guard.
pub(crate) struct IsolateGuard<'a> {
    gate: &'a SnapshotGate,
    key: SnapshotKey,
    _not_send: PhantomData<*const ()>,
}

impl Drop for IsolateGuard<'_> {
    fn drop(&mut self) {
        THREAD_HELD.with(|cell| match cell.get() {
            ThreadHeld::Isolates { key, count } if key == self.key && count > 1 => {
                cell.set(ThreadHeld::Isolates {
                    key,
                    count: count - 1,
                });
            }
            _ => cell.set(ThreadHeld::None),
        });

        let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        if let GateState::Isolates { key, active } = *state {
            debug_assert_eq!(key, self.key);
            if active <= 1 {
                *state = GateState::Idle;
                self.gate.cvar.notify_all();
            } else {
                *state = GateState::Isolates {
                    key,
                    active: active - 1,
                };
            }
        }
    }
}

/// Acquire permission to create and hold a V8 isolate booted from `key`.
///
/// - Same `key` across threads: proceeds immediately (full parallelism).
/// - Different `key` on another thread: waits until existing isolates drop.
/// - Different `key` on the **same** thread: panics immediately instead of deadlocking.
pub(crate) fn acquire_isolate(key: SnapshotKey) -> IsolateGuard<'static> {
    SNAPSHOT_GATE.acquire_isolate(key)
}

/// RAII token held while `v8::Isolate::snapshot_creator` is running.
pub(crate) struct CreatorGuard<'a> {
    gate: &'a SnapshotGate,
    _not_send: PhantomData<*const ()>,
}

impl Drop for CreatorGuard<'_> {
    fn drop(&mut self) {
        THREAD_HELD.with(|cell| cell.set(ThreadHeld::None));

        let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        *state = GateState::Idle;
        self.gate.cvar.notify_all();
    }
}

/// Acquire exclusive permission to run `v8::Isolate::snapshot_creator`.
pub(crate) fn acquire_creator() -> CreatorGuard<'static> {
    SNAPSHOT_GATE.acquire_creator()
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc, Barrier};
    use std::time::Duration;

    use super::*;

    const BLOCK_WAIT: Duration = Duration::from_millis(25);
    const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

    #[test]
    fn snapshot_key_identifies_embedded_identical_and_distinct_blobs() {
        assert_eq!(
            SnapshotKey::from_bytes(DOM_SHIM_SNAPSHOT),
            SnapshotKey::DomShim
        );
        let cloned = DOM_SHIM_SNAPSHOT.to_vec();
        assert_eq!(SnapshotKey::from_bytes(&cloned), SnapshotKey::DomShim);
        let a = vec![1u8, 2, 3, 4];
        let a_clone = a.clone();
        let b = vec![1u8, 2, 3, 5];
        assert_eq!(
            SnapshotKey::from_bytes(&a),
            SnapshotKey::from_bytes(&a_clone)
        );
        assert_ne!(SnapshotKey::from_bytes(&a), SnapshotKey::from_bytes(&b));
    }

    #[test]
    fn gate_same_key_runs_in_true_parallel_across_threads() {
        let gate = Arc::new(SnapshotGate::new());
        let barrier = Arc::new(Barrier::new(2));

        let g1 = Arc::clone(&gate);
        let b1 = Arc::clone(&barrier);
        let t1 = std::thread::spawn(move || {
            let _guard = g1.acquire_isolate(SnapshotKey::DomShim);
            // Both threads must hold guards simultaneously to pass the barrier.
            b1.wait();
        });

        let g2 = Arc::clone(&gate);
        let b2 = Arc::clone(&barrier);
        let t2 = std::thread::spawn(move || {
            let _guard = g2.acquire_isolate(SnapshotKey::DomShim);
            b2.wait();
        });

        t1.join().unwrap();
        t2.join().unwrap();
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);
    }

    #[test]
    fn gate_same_key_allows_same_thread_nesting_and_returns_to_idle() {
        let gate = SnapshotGate::new();
        let g1 = gate.acquire_isolate(SnapshotKey::DomShim);
        let g2 = gate.acquire_isolate(SnapshotKey::DomShim);
        assert_eq!(
            *gate.state.lock().unwrap(),
            GateState::Isolates {
                key: SnapshotKey::DomShim,
                active: 2
            }
        );
        drop(g1);
        assert_eq!(
            *gate.state.lock().unwrap(),
            GateState::Isolates {
                key: SnapshotKey::DomShim,
                active: 1
            }
        );
        drop(g2);
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);
    }

    #[test]
    fn gate_different_key_blocks_until_all_active_isolates_drop() {
        let gate = Arc::new(SnapshotGate::new());
        let (k1_a_ready_tx, k1_a_ready_rx) = mpsc::channel();
        let (k1_a_drop_tx, k1_a_drop_rx) = mpsc::channel();
        let (k1_b_ready_tx, k1_b_ready_rx) = mpsc::channel();
        let (k1_b_drop_tx, k1_b_drop_rx) = mpsc::channel();
        let (k2_acquired_tx, k2_acquired_rx) = mpsc::channel();

        let g_a = Arc::clone(&gate);
        let t_a = std::thread::spawn(move || {
            let _guard = g_a.acquire_isolate(SnapshotKey::Default);
            k1_a_ready_tx.send(()).unwrap();
            k1_a_drop_rx.recv().unwrap();
        });
        let g_b = Arc::clone(&gate);
        let t_b = std::thread::spawn(move || {
            let _guard = g_b.acquire_isolate(SnapshotKey::Default);
            k1_b_ready_tx.send(()).unwrap();
            k1_b_drop_rx.recv().unwrap();
        });

        k1_a_ready_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();
        k1_b_ready_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();

        let g_k2 = Arc::clone(&gate);
        let t_k2 = std::thread::spawn(move || {
            let _guard = g_k2.acquire_isolate(SnapshotKey::DomShim);
            k2_acquired_tx.send(()).unwrap();
        });

        // While both K1 guards are alive, K2 must remain blocked.
        assert!(k2_acquired_rx.recv_timeout(BLOCK_WAIT).is_err());

        // Drop only the first K1 guard (active: 2 -> 1); K2 must STILL be blocked.
        k1_a_drop_tx.send(()).unwrap();
        t_a.join().unwrap();
        assert!(k2_acquired_rx.recv_timeout(BLOCK_WAIT).is_err());

        // Drop the second K1 guard (active: 1 -> 0); K2 must unblock immediately.
        k1_b_drop_tx.send(()).unwrap();
        t_b.join().unwrap();
        k2_acquired_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();

        t_k2.join().unwrap();
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);
    }

    #[test]
    fn gate_creator_blocks_until_isolates_drop_and_blocks_subsequent_waiters() {
        let gate = Arc::new(SnapshotGate::new());

        let (iso_ready_tx, iso_ready_rx) = mpsc::channel();
        let (iso_drop_tx, iso_drop_rx) = mpsc::channel();
        let g_iso = Arc::clone(&gate);
        let t_iso = std::thread::spawn(move || {
            let _guard = g_iso.acquire_isolate(SnapshotKey::Default);
            iso_ready_tx.send(()).unwrap();
            iso_drop_rx.recv().unwrap();
        });
        iso_ready_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();

        // Creator waits for active isolate to drop.
        let (c1_ready_tx, c1_ready_rx) = mpsc::channel();
        let (c1_drop_tx, c1_drop_rx) = mpsc::channel();
        let g_c1 = Arc::clone(&gate);
        let t_c1 = std::thread::spawn(move || {
            let _guard = g_c1.acquire_creator();
            c1_ready_tx.send(()).unwrap();
            c1_drop_rx.recv().unwrap();
        });

        assert!(c1_ready_rx.recv_timeout(BLOCK_WAIT).is_err());
        iso_drop_tx.send(()).unwrap();
        t_iso.join().unwrap();
        c1_ready_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();

        // While Creator 1 is active, both an Isolate and Creator 2 must block.
        let (iso2_tx, iso2_rx) = mpsc::channel();
        let g_iso2 = Arc::clone(&gate);
        let t_iso2 = std::thread::spawn(move || {
            let _guard = g_iso2.acquire_isolate(SnapshotKey::DomShim);
            iso2_tx.send(()).unwrap();
        });

        let (c2_tx, c2_rx) = mpsc::channel();
        let g_c2 = Arc::clone(&gate);
        let t_c2 = std::thread::spawn(move || {
            let _guard = g_c2.acquire_creator();
            c2_tx.send(()).unwrap();
        });

        assert!(iso2_rx.recv_timeout(BLOCK_WAIT).is_err());
        assert!(c2_rx.recv_timeout(BLOCK_WAIT).is_err());

        // Release Creator 1; both waiters must proceed and finish cleanly.
        c1_drop_tx.send(()).unwrap();
        t_c1.join().unwrap();
        iso2_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();
        c2_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();

        t_iso2.join().unwrap();
        t_c2.join().unwrap();
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);
    }

    #[test]
    fn gate_recovers_cleanly_when_guard_holder_panics() {
        let gate = Arc::new(SnapshotGate::new());

        // Single IsolateGuard holder panics -> Idle.
        let g_iso = Arc::clone(&gate);
        let panic_iso = std::thread::spawn(move || {
            let _guard = g_iso.acquire_isolate(SnapshotKey::Default);
            panic!("simulated panic while holding IsolateGuard");
        });
        assert!(panic_iso.join().is_err());
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);

        // Two threads hold K1 (active=2); one panics -> active=1 (still busy),
        // then the surviving thread drops -> Idle.
        let (survivor_ready_tx, survivor_ready_rx) = mpsc::channel();
        let (survivor_drop_tx, survivor_drop_rx) = mpsc::channel();
        let g_surv = Arc::clone(&gate);
        let t_surv = std::thread::spawn(move || {
            let _guard = g_surv.acquire_isolate(SnapshotKey::Default);
            survivor_ready_tx.send(()).unwrap();
            survivor_drop_rx.recv().unwrap();
        });
        survivor_ready_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();

        let g_panic2 = Arc::clone(&gate);
        let t_panic2 = std::thread::spawn(move || {
            let _guard = g_panic2.acquire_isolate(SnapshotKey::Default);
            panic!("simulated partial panic while another isolate is alive");
        });
        assert!(t_panic2.join().is_err());
        assert_eq!(
            *gate.state.lock().unwrap(),
            GateState::Isolates {
                key: SnapshotKey::Default,
                active: 1
            }
        );
        survivor_drop_tx.send(()).unwrap();
        t_surv.join().unwrap();
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);

        // Nested same-thread guards (count=2) unwind cleanly -> Idle.
        let g_nested = Arc::clone(&gate);
        let t_nested = std::thread::spawn(move || {
            let _g1 = g_nested.acquire_isolate(SnapshotKey::Default);
            let _g2 = g_nested.acquire_isolate(SnapshotKey::Default);
            panic!("simulated panic while holding nested IsolateGuards");
        });
        assert!(t_nested.join().is_err());
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);

        // CreatorGuard holder panics -> Idle.
        let g_creator = Arc::clone(&gate);
        let panic_creator = std::thread::spawn(move || {
            let _guard = g_creator.acquire_creator();
            panic!("simulated panic while holding CreatorGuard");
        });
        assert!(panic_creator.join().is_err());
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);

        // Gate remains fully usable after panics.
        let _ok = gate.acquire_isolate(SnapshotKey::DomShim);
    }

    #[test]
    fn gate_same_thread_creator_reentry_panics_for_both_isolate_and_creator() {
        let gate = SnapshotGate::new();
        let creator_guard = gate.acquire_creator();

        let iso_err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = gate.acquire_isolate(SnapshotKey::Default);
        }));
        assert!(iso_err.is_err());

        let creator_err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = gate.acquire_creator();
        }));
        assert!(creator_err.is_err());

        assert_eq!(*gate.state.lock().unwrap(), GateState::CreatingSnapshot);
        drop(creator_guard);
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);
    }

    #[test]
    fn gate_same_thread_isolate_reentry_panics_for_different_key_and_creator() {
        let gate = SnapshotGate::new();
        let iso_guard = gate.acquire_isolate(SnapshotKey::Default);

        let diff_key_err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = gate.acquire_isolate(SnapshotKey::DomShim);
        }));
        assert!(diff_key_err.is_err());

        let creator_err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = gate.acquire_creator();
        }));
        assert!(creator_err.is_err());

        assert_eq!(
            *gate.state.lock().unwrap(),
            GateState::Isolates {
                key: SnapshotKey::Default,
                active: 1
            }
        );
        drop(iso_guard);
        assert_eq!(*gate.state.lock().unwrap(), GateState::Idle);
    }
}
