//! Stharness is a terminal-first local coding agent backed by a model server
//! you host. The crate holds every package the binary and the benchmark
//! runner share.

pub mod agent;
pub mod base64;
pub mod config;
pub mod diff;
pub mod gzip;
pub mod http;
pub mod json;
pub mod prompts;
pub mod llm;
pub mod perms;
pub mod search;
pub mod store;
pub mod sha256;
pub mod tar;
pub mod template;
pub mod tools;
pub mod term;

/// Errors cross package boundaries as boxed values with a readable message.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub const VERSION: &str = env!("STHARNESS_VERSION");
pub const COMMIT: &str = env!("STHARNESS_COMMIT");
pub const DATE: &str = env!("STHARNESS_DATE");
