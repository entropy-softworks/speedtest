//! The Entropy speed test protocol, version 1 (`docs/PROTOCOL.md`).
//!
//! Shared by the server, the CLI/library client and the web page (this crate
//! builds for `wasm32-unknown-unknown`), so all three agree on the wire types,
//! the signed server list and the arithmetic that turns samples into results.

pub mod envelope;
pub mod payload;
pub mod stats;
pub mod types;

pub use types::*;

/// Protocol version carried in `/v1/info` and the result document.
pub const PROTOCOL_VERSION: u32 = 1;

/// Response header naming the server that answered.
pub const HEADER_SERVER: &str = "speedtest-server";
/// Response header present (value `1`) when the caller is inside the server's site.
pub const HEADER_ON_NET: &str = "speedtest-on-net";
