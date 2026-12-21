//! How a configured server is reached for one project.

use super::http::HttpSpec;
use super::stdio::StdioSpec;
use crate::config::mcp::MCPServer;

pub const TRANSPORT_STDIO: &str = "stdio";
pub const TRANSPORT_HTTP: &str = "http";
pub const PROJECT_TOKEN: &str = "{project}";

#[derive(Debug, Clone)]
pub enum Spec {
    Stdio(StdioSpec),
    HTTP(HttpSpec),
    None,
}

/// Reports whether the server is offered to a turn.
pub fn usable(s: &MCPServer) -> bool {
    s.enabled && s.problem.is_empty()
}

/// Reports whether a tool is offered to a turn.
pub fn offers(s: &MCPServer, tool: &str) -> bool {
    !s.disabled.iter().any(|t| t == tool)
}

/// Reports whether the server runs once per project.
pub fn per_project(s: &MCPServer) -> bool {
    if s.transport != TRANSPORT_STDIO {
        return false;
    }
    if s.cwd.contains(PROJECT_TOKEN) || s.args.iter().any(|a| a.contains(PROJECT_TOKEN)) {
        return true;
    }
    s.env.values().any(|v| v.contains(PROJECT_TOKEN))
}

/// How to reach the server for one project, with the project token replaced.
/// An empty project leaves the token as written.
pub fn spec(s: &MCPServer, project: &str) -> Spec {
    let sub = |v: &str| -> String {
        if project.is_empty() {
            v.to_string()
        } else {
            v.replace(PROJECT_TOKEN, project)
        }
    };
    if s.transport == TRANSPORT_HTTP {
        return Spec::HTTP(HttpSpec {
            url: s.url.clone(),
            headers: s.headers.clone(),
        });
    }
    let args: Vec<String> = s.args.iter().map(|a| sub(a)).collect();
    let mut env: Vec<String> = s
        .env
        .iter()
        .map(|(k, v)| format!("{}={}", k, sub(v)))
        .collect();
    env.sort();
    Spec::Stdio(StdioSpec {
        command: s.command.clone(),
        args,
        env,
        dir: sub(&s.cwd),
        log_path: None,
    })
}

/// Whether two records launch the same way (everything but the allow list and
/// read-only, which can change without restarting).
pub fn same_launch(a: &MCPServer, b: &MCPServer) -> bool {
    a.transport == b.transport
        && a.command == b.command
        && a.args == b.args
        && a.env == b.env
        && a.cwd == b.cwd
        && a.url == b.url
        && a.headers == b.headers
}

pub fn server_usable(s: &MCPServer) -> bool {
    usable(s)
}

pub fn server_allows(s: &MCPServer, tool: &str) -> bool {
    s.allow.iter().any(|t| t == tool)
}
