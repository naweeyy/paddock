//! paddock core: everything shared by the agent, the CLI and the Tauri app.
//!
//! - [`paths`]: wire path normalization and Windows name checks.
//! - [`filter`]: `.gitignore`-style exclusions.
//! - [`manifest`]: directory scanning with blake3 content hashes.
//! - [`plan`]: three-way comparison (base / local / remote) for push and pull.
//! - [`proto`]: request/response messages and their framing on the wire.
//! - [`tls`]: self-signed agent identity and certificate pinning.
//! - [`pair`]: PIN pairing (SPAKE2) bound to the TLS certificate.
//! - [`fsutil`]: small filesystem helpers (atomic writes, retries on locked files).

pub mod filter;
pub mod fivem;
pub mod fsutil;
pub mod manifest;
pub mod pair;
pub mod paths;
pub mod plan;
pub mod proto;
pub mod tls;

pub use filter::Filter;
pub use manifest::{Entry, Hash, Manifest};

/// Version of the wire protocol. Bumped on any incompatible change.
pub const PROTOCOL_VERSION: u32 = 1;

/// Public key (minisign, base64 as Tauri writes it) that release builds are
/// signed with: the Mac app and the Windows agent only install updates signed
/// by its private key. Also in app/src-tauri/tauri.conf.json.
pub const UPDATE_PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDlBRkQyNzVBMzI5QUFDODQKUldTRXJKb3lXaWY5bWljOWJLQzh6a1lwdWkrWUJrN3RtN0Q3TVVWdmdISWl1UWZDdmI0ZDRTL1MK";

/// Default TCP port of the agent.
pub const DEFAULT_PORT: u16 = 7420;

/// Default local port the paddock-bridge resource polls (127.0.0.1 only).
pub const DEFAULT_BRIDGE_PORT: u16 = 7421;

/// mDNS service type the agent advertises.
pub const MDNS_SERVICE: &str = "_paddock._tcp.local.";

/// Size of one upload/download chunk.
pub const CHUNK_SIZE: usize = 1024 * 1024;
