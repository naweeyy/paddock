//! paddock client library: shared by the CLI and the Tauri app.

pub mod clone;
pub mod conn;
pub mod discover;
pub mod git;
pub mod home;
pub mod hooks;
pub mod ops;
pub mod project;
pub mod watch;

pub use home::Home;
pub use ops::{Analysis, NoProgress, Progress, SyncError, SyncSession};
pub use project::Project;
