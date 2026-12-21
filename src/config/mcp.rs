//! mcp.json shapes: the mcpServers object MCP servers publish in their READMEs,
//! with the harness's own fields beside each entry.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crate::json::{obj, s, Value};
use crate::Result as CrateResult;

pub const MAX_MCP_TIMEOUT_S: i64 = 3600;

#[derive(Debug, Clone, Default)]
pub struct MCPServer {
    pub name: String,
    pub enabled: bool,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub timeout: Duration,
    pub read_only: bool,
    pub allow: Vec<String>,
    pub disabled: Vec<String>,
    pub problem: String,
}

impl MCPServer {
    pub fn clone_server(&self) -> MCPServer {
        self.clone()
    }

    pub fn allows(&self, tool: &str) -> bool {
        self.allow.iter().any(|t| t == tool)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileMCPServer {
    pub kind: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub enabled: Option<bool>,
    pub timeout_s: Option<i64>,
    pub read_only: Option<bool>,
    pub allow: Vec<String>,
    pub disabled: Vec<String>,
}

pub fn valid_server_name(name: &str) -> bool {
    let len = name.len();
    (1..=32).contains(&len)
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn string_map(v: &Value, key: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(fields) = v.get(key).and_then(|x| x.as_obj()) {
        for (k, val) in fields {
            if let Some(text) = val.str() {
                out.insert(k.clone(), text.to_string());
            }
        }
    }
    out
}

fn map_json(m: &BTreeMap<String, String>) -> Value {
    obj(m.iter().map(|(k, v)| (k.as_str(), s(v))).collect())
}

/// Turn the file into servers sorted by name. A record that cannot run keeps
/// its problem, which is also a note.
pub fn resolve_mcp(servers: BTreeMap<String, FileMCPServer>) -> (Vec<MCPServer>, Vec<String>) {
    let mut notes = Vec::new();
    let mut out = Vec::new();
    let mut names: Vec<&String> = servers.keys().collect();
    names.sort();
    for n in names {
        let srv = resolve_server(n, &servers[n]);
        if !srv.problem.is_empty() {
            notes.push(format!("MCP server \"{}\" cannot run. {}", n, srv.problem));
        }
        out.push(srv);
    }
    (out, notes)
}

fn resolve_server(name: &str, f: &FileMCPServer) -> MCPServer {
    let mut srv = MCPServer {
        name: name.to_string(),
        enabled: true,
        command: f.command.clone().unwrap_or_default(),
        args: f.args.clone(),
        env: f.env.clone(),
        cwd: f.cwd.clone().unwrap_or_default(),
        url: f.url.clone().unwrap_or_default(),
        headers: f.headers.clone(),
        ..Default::default()
    };
    if let Some(v) = f.enabled {
        srv.enabled = v;
    }
    if let Some(v) = f.read_only {
        srv.read_only = v;
    }
    srv.allow = normalise_tools(&f.allow);
    srv.disabled = normalise_tools(&f.disabled);
    let problem = |p: &str, srv: &mut MCPServer| {
        if srv.problem.is_empty() {
            srv.problem = p.to_string();
        }
    };
    if !valid_server_name(name) {
        problem(
            "The name may hold only letters, digits, - and _, up to 32.",
            &mut srv,
        );
    }
    match &f.kind {
        Some(t) => match t.as_str() {
            "stdio" => srv.transport = "stdio".into(),
            "http" | "streamable-http" | "streamableHttp" => srv.transport = "http".into(),
            other => {
                problem(
                    &format!("Type \"{}\" is not stdio or http.", other),
                    &mut srv,
                );
                srv.transport = other.to_string();
            }
        },
        None => {
            if !srv.command.is_empty() {
                srv.transport = "stdio".into();
            } else if !srv.url.is_empty() {
                srv.transport = "http".into();
            } else {
                problem("Set a command or a url.", &mut srv);
            }
        }
    }
    if srv.transport == "stdio" && srv.command.is_empty() {
        problem("A stdio server needs a command.", &mut srv);
    }
    if srv.transport == "http"
        && !(srv.url.starts_with("http://") || srv.url.starts_with("https://"))
    {
        problem(
            "An http server needs a url starting http:// or https://.",
            &mut srv,
        );
    }
    if let Some(t) = f.timeout_s {
        if (1..=MAX_MCP_TIMEOUT_S).contains(&t) {
            srv.timeout = Duration::from_secs(t as u64);
        } else {
            problem(
                &format!(
                    "Timeout {} is outside 1 to {} seconds.",
                    t, MAX_MCP_TIMEOUT_S
                ),
                &mut srv,
            );
        }
    }
    srv
}

pub fn normalise_tools(input: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in input {
        let t = t.trim();
        if !t.is_empty() && !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    out.sort();
    out
}

pub fn file_mcp_from(servers: &[MCPServer]) -> BTreeMap<String, FileMCPServer> {
    let mut out = BTreeMap::new();
    for srv in servers {
        let f = FileMCPServer {
            kind: if srv.transport.is_empty() {
                None
            } else {
                Some(srv.transport.clone())
            },
            command: if srv.command.is_empty() {
                None
            } else {
                Some(srv.command.clone())
            },
            args: srv.args.clone(),
            env: srv.env.clone(),
            cwd: if srv.cwd.is_empty() {
                None
            } else {
                Some(srv.cwd.clone())
            },
            url: if srv.url.is_empty() {
                None
            } else {
                Some(srv.url.clone())
            },
            headers: srv.headers.clone(),
            enabled: if srv.enabled { None } else { Some(false) },
            timeout_s: if srv.timeout.is_zero() {
                None
            } else {
                Some(srv.timeout.as_secs() as i64)
            },
            read_only: if srv.read_only { Some(true) } else { None },
            allow: srv.allow.clone(),
            disabled: srv.disabled.clone(),
        };
        out.insert(srv.name.clone(), f);
    }
    out
}

fn file_server_json(f: &FileMCPServer) -> Value {
    let mut fields: Vec<(&str, Value)> = Vec::new();
    if let Some(t) = &f.kind {
        fields.push(("type", s(t)));
    }
    if let Some(c) = &f.command {
        fields.push(("command", s(c)));
    }
    if !f.args.is_empty() {
        fields.push(("args", Value::Arr(f.args.iter().map(|a| s(a)).collect())));
    }
    if !f.env.is_empty() {
        fields.push(("env", map_json(&f.env)));
    }
    if let Some(c) = &f.cwd {
        fields.push(("cwd", s(c)));
    }
    if let Some(u) = &f.url {
        fields.push(("url", s(u)));
    }
    if !f.headers.is_empty() {
        fields.push(("headers", map_json(&f.headers)));
    }
    if let Some(e) = f.enabled {
        fields.push(("enabled", Value::Bool(e)));
    }
    if let Some(t) = f.timeout_s {
        fields.push(("timeout_s", Value::Int(t)));
    }
    if let Some(r) = f.read_only {
        fields.push(("read_only", Value::Bool(r)));
    }
    if !f.allow.is_empty() {
        fields.push(("allow", Value::Arr(f.allow.iter().map(|a| s(a)).collect())));
    }
    if !f.disabled.is_empty() {
        fields.push((
            "disabled_tools",
            Value::Arr(f.disabled.iter().map(|a| s(a)).collect()),
        ));
    }
    obj(fields)
}

pub fn file_mcp_to_json(servers: &BTreeMap<String, FileMCPServer>) -> Value {
    let servers_json = obj(servers
        .iter()
        .map(|(name, f)| (name.as_str(), file_server_json(f)))
        .collect());
    obj(vec![("mcpServers", servers_json)])
}

/// Read mcp.json. A missing file is no servers.
pub fn read_mcp(path: &Path) -> CrateResult<BTreeMap<String, FileMCPServer>> {
    let mut out = BTreeMap::new();
    let raw = match std::fs::read_to_string(path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("Read {}: {}", path.display(), e).into()),
    };
    let v = crate::json::parse(&raw).map_err(|e| {
        format!(
            "Read {}: {}: fix the JSON or delete the file to turn MCP off",
            path.display(),
            e
        )
    })?;
    let Some(servers) = v.get("mcpServers") else {
        return Ok(out);
    };
    for (name, item) in servers.obj_or_empty() {
        let mut f = FileMCPServer::default();
        f.kind = item.opt_str("type");
        f.command = item.opt_str("command");
        f.args = crate::json::str_list(item, "args");
        f.env = string_map(item, "env");
        f.cwd = item.opt_str("cwd");
        f.url = item.opt_str("url");
        f.headers = string_map(item, "headers");
        f.enabled = item.opt_bool("enabled");
        f.timeout_s = item.opt_int("timeout_s");
        f.read_only = item.opt_bool("read_only");
        f.allow = crate::json::str_list(item, "allow");
        f.disabled = crate::json::str_list(item, "disabled_tools");
        out.insert(name.clone(), f);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_stdio_and_http_entries() {
        let mut file = BTreeMap::new();
        file.insert(
            "zeta".into(),
            FileMCPServer {
                command: Some("npx".into()),
                args: vec!["-y".into(), "srv".into()],
                ..Default::default()
            },
        );
        file.insert(
            "alpha".into(),
            FileMCPServer {
                url: Some("http://127.0.0.1:9000".into()),
                allow: vec!["b".into(), " a ".into(), "a".into()],
                ..Default::default()
            },
        );
        let (servers, notes) = resolve_mcp(file);
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "alpha");
        assert_eq!(servers[0].transport, "http");
        assert_eq!(servers[0].allow, vec!["a", "b"]);
        assert_eq!(servers[1].transport, "stdio");
        assert!(notes.is_empty());
    }

    #[test]
    fn keeps_problem_for_unrunnable_entry() {
        let mut file = BTreeMap::new();
        file.insert(
            "bad name!".into(),
            FileMCPServer {
                kind: Some("grpc".into()),
                ..Default::default()
            },
        );
        let (servers, notes) = resolve_mcp(file);
        assert!(!servers[0].problem.is_empty());
        assert_eq!(servers[0].transport, "grpc");
        assert!(!notes.is_empty());
        assert_eq!(file_mcp_from(&servers).len(), 1);
    }
}
