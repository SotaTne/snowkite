//! Top-level [`StateProvider`] trait grouping browser state backends.

use crate::cookie::CookieStore;
use crate::error::StateResult;
use crate::storage::WebStorage;

/// Storage-agnostic browser state provider injected into `snowkite-runtime`.
pub trait StateProvider {
    fn cookies(&self) -> &dyn CookieStore;
    fn cookies_mut(&mut self) -> &mut dyn CookieStore;

    fn storage(&self) -> &dyn WebStorage;
    fn storage_mut(&mut self) -> &mut dyn WebStorage;

    /// Persist any buffered state changes to the underlying backend.
    fn flush(&mut self) -> StateResult<()> {
        Ok(())
    }
}
