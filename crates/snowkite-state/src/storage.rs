//! Web Storage (`localStorage` / `sessionStorage`) trait.

use crate::error::StateResult;

/// Distinguishes persistent `localStorage` from per-session `sessionStorage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StorageKind {
    Local,
    Session,
}

/// Storage-agnostic Web Storage interface scoped by `(StorageKind, origin)`.
pub trait WebStorage {
    fn get_item(&self, kind: StorageKind, origin: &str, key: &str) -> StateResult<Option<String>>;

    fn set_item(
        &mut self,
        kind: StorageKind,
        origin: &str,
        key: &str,
        value: &str,
    ) -> StateResult<()>;

    fn remove_item(&mut self, kind: StorageKind, origin: &str, key: &str) -> StateResult<()>;

    fn clear(&mut self, kind: StorageKind, origin: &str) -> StateResult<()>;

    fn keys(&self, kind: StorageKind, origin: &str) -> StateResult<Vec<String>>;

    /// Return all `(key, value)` pairs for `(kind, origin)` (used to seed page storage).
    fn entries(&self, kind: StorageKind, origin: &str) -> StateResult<Vec<(String, String)>>;
}
