//! paddock agent: runs on the Windows PC next to FXServer, receives files and
//! replaces resources atomically.

pub mod autostart;
pub mod bridge;
pub mod cfgfile;
pub mod config;
pub mod diagnose;
pub mod fxmanifest;
pub mod mdns;
pub mod perf;
pub mod runtime;
pub mod server;
pub mod service;
pub mod store;
pub mod update;

pub use config::AgentConfig;
pub use server::{Agent, AgentHandle, AgentOptions};
