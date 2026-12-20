//! Configuration and the state directory: config.json, allowlist.json, mcp.json,
//! memory.md, routines.json and the atomic write everything that persists uses.

pub mod atomic;
pub mod config;
pub mod lock;
pub mod mcp;
pub mod memory;
pub mod paths;
pub mod store;

pub use atomic::{write_atomic, write_atomic_nosync};
pub use config::*;
pub use mcp::*;
pub use paths::Paths;
pub use store::Store;
