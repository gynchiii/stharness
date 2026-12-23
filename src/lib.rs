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

/// Fill `buf` with cryptographically secure OS randomness.
pub fn fill_random(buf: &mut [u8]) -> std::result::Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(buf))
            .map_err(|e| e.to_string())
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("BCryptGenRandom 0x{:x}", status))
        }
    }
}
