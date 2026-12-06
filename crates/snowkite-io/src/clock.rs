//! Pluggable monotonic clock and async sleep trait.

use std::future::Future;
use std::time::Duration;

/// Monotonic time source and async timer sleep used by `snowkite-runtime`'s event loop.
///
/// Production callers typically use `snowkite_io_std::TokioClock`, while tests
/// and deterministic sandboxes can supply a virtual or instant clock.
pub trait Clock {
    type Sleep<'a>: Future<Output = ()> + 'a
    where
        Self: 'a;

    /// Monotonic timestamp in milliseconds from an arbitrary epoch.
    fn now_ms(&self) -> u64;

    /// Asynchronously wait until `duration` has elapsed.
    fn sleep(&self, duration: Duration) -> Self::Sleep<'_>;
}
