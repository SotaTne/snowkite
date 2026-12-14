//! Runtime-agnostic Chrome DevTools Protocol (CDP) core for Snowkite.
//!
//! Structured identically to Kitesurf's `cdp/` layout (`connection` + one
//! module per CDP domain), with zero WebSocket or runtime coupling by default
//! so every CDP flow can be tested in-memory over pluggable `HttpTransport`
//! and `Clock`. Enable the `server` feature for the `axum`-backed WebSocket
//! and `/json/version` discovery server.

#![forbid(unsafe_code)]

mod browser;
mod connection;
mod emulation;
mod log;
mod network;
mod page;
mod protocol;
mod runtime;
#[cfg(feature = "server")]
mod server;
mod storage;
mod target;
#[cfg(feature = "transport")]
mod transport;
#[cfg(feature = "transport")]
pub use transport::spawn_cdp;

pub use connection::CdpConnection;
pub use protocol::{CdpError, CdpEvent, CdpEventName, CdpOutgoing, CdpRequest, CdpResponse};
#[cfg(feature = "server")]
pub use server::{cdp_router, CdpServer};
