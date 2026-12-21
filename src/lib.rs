#![allow(clippy::all)]
#![allow(deprecated)]
#![allow(unused)]
//! Stharness is a terminal-first local coding agent backed by a model server
//! you host. The crate holds every package the binary and the benchmark
//! runner share.

pub mod agent;
pub mod base64;
pub mod config;
pub mod diff;
pub mod eval;
pub mod git;
pub mod gzip;
pub mod http;
pub mod json;
pub mod llm;
pub mod mcp;
pub mod perms;
pub mod prompts;
pub mod routines;
pub mod search;
pub mod server;
pub mod service;
pub mod sha256;
pub mod store;
pub mod tar;
pub mod template;
pub mod term;
pub mod tools;
pub mod tui;
pub mod update;

/// Errors cross package boundaries as boxed values with a readable message.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub const VERSION: &str = env!("STHARNESS_VERSION");
pub const COMMIT: &str = env!("STHARNESS_COMMIT");
pub const DATE: &str = env!("STHARNESS_DATE");
pub const RUSTC: &str = env!("STHARNESS_RUSTC");
