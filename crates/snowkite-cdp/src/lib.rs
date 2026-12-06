//! Runtime-agnostic Chrome DevTools Protocol (CDP) core for Snowkite.
//!
//! Structured identically to Kitesurf's `cdp/` layout (`connection` + one
//! module per CDP domain), with zero WebSocket or runtime coupling so every
//! CDP flow can be tested in-memory over pluggable `HttpTransport` and `Clock`.

#![forbid(unsafe_code)]

mod browser;
mod connection;
mod page;
mod protocol;
mod runtime;
mod target;

pub use connection::CdpConnection;
pub use protocol::{CdpError, CdpEvent, CdpEventName, CdpOutgoing, CdpRequest, CdpResponse};
