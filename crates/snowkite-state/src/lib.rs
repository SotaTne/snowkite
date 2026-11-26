//! Storage-agnostic state provider traits for Snowkite.
//!
//! This crate intentionally has zero external dependencies and provides no
//! concrete storage backend. Callers depend on these traits so state backends
//! (in-memory, local filesystem, SQLite, Redis, external APIs) can be swapped
//! without lock-in.

#![forbid(unsafe_code)]

mod cookie;
mod error;
mod provider;
mod storage;

pub use cookie::{format_cookie_header, Cookie, CookieStore, SameSite};
pub use error::{StateError, StateResult};
pub use provider::StateProvider;
pub use storage::{StorageKind, WebStorage};
