//! Pure cookie data model and storage-agnostic [`CookieStore`] CRUD trait.
//!
//! RFC 6265 parsing, domain/path matching, expiry checks, and `SameSite`
//! filtering belong to `snowkite-runtime`, keeping this crate purely types and
//! traits so any storage backend can implement it cleanly.

use crate::error::StateResult;

/// Cookie `SameSite` attribute policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
    None,
}

/// A single stored browser cookie record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub same_site: Option<SameSite>,
    pub expires_at_ms: Option<i64>,
}

/// Storage-agnostic cookie persistence interface.
pub trait CookieStore {
    /// Return all stored cookies.
    fn get_all_cookies(&self) -> StateResult<Vec<Cookie>>;

    /// Insert or replace a cookie keyed by `(domain, path, name)`.
    fn set_cookie(&mut self, cookie: Cookie) -> StateResult<()>;

    /// Remove cookies matching `name` and optional `domain` / `path` filters.
    /// Returns the number of removed cookies.
    fn remove_cookie(
        &mut self,
        name: &str,
        domain: Option<&str>,
        path: Option<&str>,
    ) -> StateResult<usize>;

    /// Remove all stored cookies.
    fn clear_cookies(&mut self) -> StateResult<()>;
}
