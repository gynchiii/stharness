//! A Model Context Protocol client for tools alone: it starts a server, lists
//! its tools and calls them, over stdio or Streamable HTTP. It declares no
//! client capabilities and answers any request a server sends it, other than
//! ping, as a method it does not have.

pub mod client;
pub mod http;
pub mod jsonrpc;
pub mod manager;
pub mod names;
pub mod result;
pub mod server;
pub mod stdio;
pub mod transport;

pub use manager::Manager;

pub const MAX_FRAME: usize = 4 << 20;
pub const LATEST_VERSION: &str = "2025-06-18";
pub const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub const ERR_CLOSED: &str = "the server connection is closed";
pub const ERR_SESSION_EXPIRED: &str = "the server ended the session";
pub const MAX_TOOLS: usize = 500;
pub const MAX_PAGES: usize = 50;
pub const MAX_DESCRIPTION: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Closed,
    SessionExpired,
    Timeout,
    Other,
}

#[derive(Debug, Clone)]
pub struct McpError {
    pub kind: ErrorKind,
    pub message: String,
}

impl McpError {
    pub fn other(message: impl Into<String>) -> McpError {
        McpError {
            kind: ErrorKind::Other,
            message: message.into(),
        }
    }
    pub fn closed(reason: &str) -> McpError {
        McpError {
            kind: ErrorKind::Closed,
            message: format!("{}: {}", ERR_CLOSED, reason),
        }
    }
    pub fn session_expired() -> McpError {
        McpError {
            kind: ErrorKind::SessionExpired,
            message: ERR_SESSION_EXPIRED.into(),
        }
    }
    pub fn timeout(message: impl Into<String>) -> McpError {
        McpError {
            kind: ErrorKind::Timeout,
            message: message.into(),
        }
    }
    pub fn is_closed(&self) -> bool {
        self.kind == ErrorKind::Closed
    }
    pub fn is_session_expired(&self) -> bool {
        self.kind == ErrorKind::SessionExpired
    }
    pub fn is_timeout(&self) -> bool {
        self.kind == ErrorKind::Timeout
    }
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

impl From<String> for McpError {
    fn from(s: String) -> McpError {
        McpError::other(s)
    }
}

impl From<&str> for McpError {
    fn from(s: &str) -> McpError {
        McpError::other(s.to_string())
    }
}

/// The reason part of a closed error ("the server connection is closed: X").
pub fn closed_reason(err: &McpError) -> String {
    let prefix = format!("{}: ", ERR_CLOSED);
    err.message
        .strip_prefix(prefix.as_str())
        .unwrap_or(&err.message)
        .to_string()
}

/// Formats a Duration the way Go's Duration.String does for whole seconds.
pub fn go_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs == 0 {
        return format!("{}ms", d.as_millis());
    }
    if secs < 60 {
        return format!("{}s", secs);
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{}h{}m{}s", h, m, s)
    } else {
        format!("{}m{}s", m, s)
    }
}
