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
use std::sync::{Condvar, Mutex, MutexGuard};

/// Identifies which V8 Startup Snapshot an isolate was booted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotKey {
    /// V8's built-in default snapshot, used by crate tests.
    #[cfg(test)]
    Default,
    /// The build-time `DOM_SHIM_SNAPSHOT` (`JsRuntime::with_dom_shim*`).
    DomShim,
    /// A test snapshot blob from `create_js_snapshot`, identified by its content hash.
    #[cfg(test)]
    Custom(u64),
}

#[cfg(test)]
impl SnapshotKey {
    pub(crate) fn from_bytes(bytes: &[u8], dom_shim: &[u8]) -> Self {
        if bytes.len() == dom_shim.len()
            && (std::ptr::eq(bytes.as_ptr(), dom_shim.as_ptr()) || bytes == dom_shim)
        {
            Self::DomShim
        } else {
            Self::Custom(hash_bytes(bytes))
        }
    }
}

#[cfg(test)]
fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher;

    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateState {
    Idle,
    Isolates {
        key: SnapshotKey,
        active: usize,
    },
    /// Only test snapshots are created at run time.
    #[cfg(test)]
    CreatingSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThreadHeld {
    None,
    Isolates {
        key: SnapshotKey,
        count: usize,
    },
    #[cfg(test)]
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

    fn lock_state(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_until(
        &self,
        mut predicate: impl FnMut(GateState) -> bool,
    ) -> MutexGuard<'_, GateState> {
        self.cvar
            .wait_while(self.lock_state(), |s| !predicate(*s))
            .unwrap_or_else(|e| e.into_inner())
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
            #[cfg(test)]
            ThreadHeld::CreatingSnapshot => {
                panic!(
                    "cannot create a JsRuntime ({key:?}) on a thread that is currently running create_js_snapshot"
                );
            }
        });

        let mut state = self.wait_until(|s| match s {
            GateState::Idle => true,
            GateState::Isolates { key: active, .. } => active == key,
            #[cfg(test)]
            GateState::CreatingSnapshot => false,
        });
        *state = match *state {
            GateState::Idle => GateState::Isolates { key, active: 1 },
            GateState::Isolates { active, .. } => GateState::Isolates {
                key,
                active: active + 1,
            },
            #[cfg(test)]
            GateState::CreatingSnapshot => unreachable!(),
        };
        drop(state);

        THREAD_HELD.with(|cell| {
            let count = match cell.get() {
                ThreadHeld::Isolates { count, .. } => count + 1,
                ThreadHeld::None => 1,
                #[cfg(test)]
                ThreadHeld::CreatingSnapshot => unreachable!(),
            };
            cell.set(ThreadHeld::Isolates { key, count });
        });

        IsolateGuard {
            gate: self,
            key,
            _not_send: PhantomData,
        }
    }

    #[cfg(test)]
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

        let mut state = self.wait_until(|s| s == GateState::Idle);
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

        let mut state = self.gate.lock_state();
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
pub(crate) fn acquire_isolate(key: SnapshotKey) -> IsolateGuard<'static> {
    SNAPSHOT_GATE.acquire_isolate(key)
}

/// RAII token held while `v8::Isolate::snapshot_creator` is running.
#[cfg(test)]
pub(crate) struct CreatorGuard<'a> {
    gate: &'a SnapshotGate,
    _not_send: PhantomData<*const ()>,
}

#[cfg(test)]
impl Drop for CreatorGuard<'_> {
    fn drop(&mut self) {
        THREAD_HELD.with(|cell| cell.set(ThreadHeld::None));

        *self.gate.lock_state() = GateState::Idle;
        self.gate.cvar.notify_all();
    }
}

/// Acquire exclusive permission to run `v8::Isolate::snapshot_creator`.
#[cfg(test)]
pub(crate) fn acquire_creator() -> CreatorGuard<'static> {
    SNAPSHOT_GATE.acquire_creator()
}

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::{mpsc, Arc, Barrier};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use super::*;

    const BLOCK_WAIT: Duration = Duration::from_millis(25);
    const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

    /// Helper that holds a gate guard on a background thread until `release()` is called.
    struct HeldThread {
        drop_tx: mpsc::Sender<()>,
        handle: JoinHandle<()>,
    }

    impl HeldThread {
        fn spawn_isolate(gate: &Arc<SnapshotGate>, key: SnapshotKey) -> Self {
            Self::spawn(gate, move |g, ready_tx, drop_rx| {
                let _guard = g.acquire_isolate(key);
                ready_tx.send(()).unwrap();
                let _ = drop_rx.recv();
            })
        }

        fn spawn<F>(gate: &Arc<SnapshotGate>, f: F) -> Self
        where
            F: FnOnce(&SnapshotGate, mpsc::Sender<()>, mpsc::Receiver<()>) + Send + 'static,
        {
            let (ready_tx, ready_rx) = mpsc::channel();
            let (drop_tx, drop_rx) = mpsc::channel();
            let gate = Arc::clone(gate);
            let handle = std::thread::spawn(move || f(&gate, ready_tx, drop_rx));
            ready_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();
            Self { drop_tx, handle }
        }

        fn release(self) {
            self.drop_tx.send(()).unwrap();
            self.handle.join().unwrap();
        }
    }

    #[test]
    fn snapshot_key_identifies_embedded_identical_and_distinct_blobs() {
        let dom_shim = b"synthetic-dom-shim-snapshot";
        assert_eq!(
            SnapshotKey::from_bytes(dom_shim, dom_shim),
            SnapshotKey::DomShim
        );
        let cloned = dom_shim.to_vec();
        assert_eq!(
            SnapshotKey::from_bytes(&cloned, dom_shim),
            SnapshotKey::DomShim
        );

        let a = vec![1u8, 2, 3, 4];
        let b = vec![1u8, 2, 3, 5];
        assert_eq!(
            SnapshotKey::from_bytes(&a, dom_shim),
            SnapshotKey::from_bytes(&a.clone(), dom_shim)
        );
        assert_ne!(
            SnapshotKey::from_bytes(&a, dom_shim),
            SnapshotKey::from_bytes(&b, dom_shim)
        );
    }

    #[test]
    fn gate_same_key_runs_in_true_parallel_across_threads() {
        let gate = Arc::new(SnapshotGate::new());
        let barrier = Arc::new(Barrier::new(2));

        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (g, b) = (Arc::clone(&gate), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    let _guard = g.acquire_isolate(SnapshotKey::DomShim);
                    b.wait();
                })
            })
            .collect();

        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(*gate.lock_state(), GateState::Idle);
    }

    #[test]
    fn gate_same_key_allows_same_thread_nesting_and_returns_to_idle() {
        let gate = SnapshotGate::new();
        let g1 = gate.acquire_isolate(SnapshotKey::DomShim);
        let g2 = gate.acquire_isolate(SnapshotKey::DomShim);
        assert_eq!(
            *gate.lock_state(),
            GateState::Isolates {
                key: SnapshotKey::DomShim,
                active: 2
            }
        );
        drop(g1);
        assert_eq!(
            *gate.lock_state(),
            GateState::Isolates {
                key: SnapshotKey::DomShim,
                active: 1
            }
        );
        drop(g2);
        assert_eq!(*gate.lock_state(), GateState::Idle);
    }

    #[test]
    fn gate_different_key_blocks_until_all_active_isolates_drop() {
        let gate = Arc::new(SnapshotGate::new());
        let h1 = HeldThread::spawn_isolate(&gate, SnapshotKey::Default);
        let h2 = HeldThread::spawn_isolate(&gate, SnapshotKey::Default);

        let (k2_tx, k2_rx) = mpsc::channel();
        let g_k2 = Arc::clone(&gate);
        let t_k2 = std::thread::spawn(move || {
            let _guard = g_k2.acquire_isolate(SnapshotKey::DomShim);
            k2_tx.send(()).unwrap();
        });

        // Blocked while active == 2 and still blocked after partial drop (active == 1).
        assert!(k2_rx.recv_timeout(BLOCK_WAIT).is_err());
        h1.release();
        assert!(k2_rx.recv_timeout(BLOCK_WAIT).is_err());

        // Unblocks immediately once active == 0.
        h2.release();
        k2_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();
        t_k2.join().unwrap();
        assert_eq!(*gate.lock_state(), GateState::Idle);
    }

    #[test]
    fn gate_creator_blocks_until_isolates_drop_and_blocks_subsequent_waiters() {
        let gate = Arc::new(SnapshotGate::new());
        let iso = HeldThread::spawn_isolate(&gate, SnapshotKey::Default);

        // Creator 1 waits until the active isolate drops.
        let (c1_ready_tx, c1_ready_rx) = mpsc::channel();
        let (c1_drop_tx, c1_drop_rx) = mpsc::channel();
        let g_c1 = Arc::clone(&gate);
        let t_c1 = std::thread::spawn(move || {
            let _guard = g_c1.acquire_creator();
            c1_ready_tx.send(()).unwrap();
            let _ = c1_drop_rx.recv();
        });
        assert!(c1_ready_rx.recv_timeout(BLOCK_WAIT).is_err());
        iso.release();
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

        c1_drop_tx.send(()).unwrap();
        t_c1.join().unwrap();
        iso2_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();
        c2_rx.recv_timeout(RELEASE_TIMEOUT).unwrap();
        t_iso2.join().unwrap();
        t_c2.join().unwrap();
        assert_eq!(*gate.lock_state(), GateState::Idle);
    }

    #[test]
    fn gate_recovers_cleanly_when_guard_holder_panics() {
        let gate = Arc::new(SnapshotGate::new());

        // Single IsolateGuard holder panics -> Idle.
        let g = Arc::clone(&gate);
        assert!(std::thread::spawn(move || {
            let _guard = g.acquire_isolate(SnapshotKey::Default);
            panic!("single isolate panic");
        })
        .join()
        .is_err());
        assert_eq!(*gate.lock_state(), GateState::Idle);

        // Partial panic (active: 2 -> 1) keeps gate busy until survivor drops.
        let survivor = HeldThread::spawn_isolate(&gate, SnapshotKey::Default);
        let g = Arc::clone(&gate);
        assert!(std::thread::spawn(move || {
            let _guard = g.acquire_isolate(SnapshotKey::Default);
            panic!("partial panic");
        })
        .join()
        .is_err());
        assert_eq!(
            *gate.lock_state(),
            GateState::Isolates {
                key: SnapshotKey::Default,
                active: 1
            }
        );
        survivor.release();
        assert_eq!(*gate.lock_state(), GateState::Idle);

        // Nested same-thread guards (count == 2) unwind cleanly -> Idle.
        let g = Arc::clone(&gate);
        assert!(std::thread::spawn(move || {
            let _g1 = g.acquire_isolate(SnapshotKey::Default);
            let _g2 = g.acquire_isolate(SnapshotKey::Default);
            panic!("nested isolate panic");
        })
        .join()
        .is_err());
        assert_eq!(*gate.lock_state(), GateState::Idle);

        // CreatorGuard holder panics -> Idle.
        let g = Arc::clone(&gate);
        assert!(std::thread::spawn(move || {
            let _guard = g.acquire_creator();
            panic!("creator panic");
        })
        .join()
        .is_err());
        assert_eq!(*gate.lock_state(), GateState::Idle);

        let _ok = gate.acquire_isolate(SnapshotKey::DomShim);
    }

    #[test]
    fn gate_same_thread_reentry_panics_without_corrupting_state() {
        let gate = SnapshotGate::new();

        // Holding Isolate(Default) rejects Isolate(DomShim) and Creator.
        let iso = gate.acquire_isolate(SnapshotKey::Default);
        assert!(catch_unwind(AssertUnwindSafe(
            || gate.acquire_isolate(SnapshotKey::DomShim)
        ))
        .is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| gate.acquire_creator())).is_err());
        assert_eq!(
            *gate.lock_state(),
            GateState::Isolates {
                key: SnapshotKey::Default,
                active: 1
            }
        );
        drop(iso);
        assert_eq!(*gate.lock_state(), GateState::Idle);

        // Holding Creator rejects both Isolate and nested Creator.
        let creator = gate.acquire_creator();
        assert!(catch_unwind(AssertUnwindSafe(
            || gate.acquire_isolate(SnapshotKey::Default)
        ))
        .is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| gate.acquire_creator())).is_err());
        assert_eq!(*gate.lock_state(), GateState::CreatingSnapshot);
        drop(creator);
        assert_eq!(*gate.lock_state(), GateState::Idle);
    }
}
