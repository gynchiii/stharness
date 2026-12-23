//! config.json shapes and resolution. File mirrors what is on disk: every
//! scalar is optional so absent and zero stay distinct. Config is resolved.

use std::time::Duration;

use crate::json::{self, obj, s, str_list, Value};
use crate::llm;
use crate::search;

pub const MODE_ASK: &str = "ask";
pub const MODE_ALLOWLIST: &str = "allowlist";
pub const MODE_FULL: &str = "full";

pub const TOOLSET_FULL: &str = "full";
pub const TOOLSET_MINIMAL: &str = "minimal";
pub const TOOLSET_READONLY: &str = "readonly";
pub const TOOLSET_CUSTOM: &str = "custom";
pub const TOOLSET_NAMES: &str = "full, minimal, readonly or custom";

pub const WORK_PLAN: &str = "plan";
pub const WORK_EXECUTE: &str = "execute";

/// One past ronto-harness (7332), which sits above quecto-harness (7331), so
/// all three daemons can run side by side.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7333";
pub const DEFAULT_CONCURRENCY: i64 = 1;
pub const MAX_CONCURRENCY: i64 = 16;
pub const MAX_DESCRIPTION: usize = 200;
pub const CONTEXT_FLOOR: i64 = 1024;
pub const CONTEXT_CEILING: i64 = 10_000_000;

pub const DEFAULT_SEARCH_MAX_HITS: i64 = 10;
pub const MAX_SEARCH_MAX_HITS: i64 = 25;
pub const DEFAULT_SEARCH_MAX_CHARS: i64 = 4000;
pub const MAX_SEARCH_MAX_CHARS: i64 = 100000;
pub const MIN_SEARCH_MAX_CHARS: i64 = 500;
pub const DEFAULT_SEARCH_TIMEOUT_S: i64 = 20;
pub const MAX_SEARCH_TIMEOUT_S: i64 = 120;

pub fn valid_toolset(v: &str) -> bool {
    matches!(
        v,
        TOOLSET_FULL | TOOLSET_MINIMAL | TOOLSET_READONLY | TOOLSET_CUSTOM
    )
}

pub fn valid_work_mode(v: &str) -> bool {
    matches!(v, WORK_PLAN | WORK_EXECUTE)
}

pub fn valid_mode(v: &str) -> bool {
    matches!(v, MODE_ASK | MODE_ALLOWLIST | MODE_FULL)
}

#[derive(Debug, Clone, Default)]
pub struct FileAgent {
    pub id: Option<String>,
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub calls: Option<Vec<String>>,
    pub url: Option<String>,
    pub key: Option<String>,
    pub protocol: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub preserve_reasoning: Option<bool>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<i64>,
    pub repeat_penalty: Option<f64>,
    pub max_tokens: Option<i64>,
    pub max_context: Option<i64>,
    pub seed: Option<i64>,
    pub concurrency: Option<i64>,
    pub description: Option<String>,
    pub instructions: Option<String>,
}

impl FileAgent {
    pub fn from_json(v: &Value) -> FileAgent {
        FileAgent {
            id: v.opt_str("id"),
            name: v.opt_str("name"),
            enabled: v.opt_bool("enabled"),
            calls: v.get("calls").map(|_| str_list(v, "calls")),
            url: v.opt_str("url"),
            key: v.opt_str("key"),
            protocol: v.opt_str("protocol"),
            model: v.opt_str("model"),
            effort: v.opt_str("effort"),
            preserve_reasoning: v.opt_bool("preserve_reasoning"),
            temperature: v.opt_float("temperature"),
            top_p: v.opt_float("top_p"),
            top_k: v.opt_int("top_k"),
            repeat_penalty: v.opt_float("repeat_penalty"),
            max_tokens: v.opt_int("max_tokens"),
            max_context: v.opt_int("max_context"),
            seed: v.opt_int("seed"),
            concurrency: v.opt_int("concurrency"),
            description: v.opt_str("description"),
            instructions: v.opt_str("instructions"),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = Vec::new();
        if let Some(x) = &self.id {
            f.push(("id", s(x)));
        }
        if let Some(x) = &self.name {
            f.push(("name", s(x)));
        }
        if let Some(x) = self.enabled {
            f.push(("enabled", Value::Bool(x)));
        }
        if let Some(x) = &self.calls {
            f.push(("calls", Value::Arr(x.iter().map(|c| s(c)).collect())));
        }
        if let Some(x) = &self.url {
            f.push(("url", s(x)));
        }
        if let Some(x) = &self.key {
            f.push(("key", s(x)));
        }
        if let Some(x) = &self.protocol {
            f.push(("protocol", s(x)));
        }
        if let Some(x) = &self.model {
            f.push(("model", s(x)));
        }
        if let Some(x) = &self.effort {
            f.push(("effort", s(x)));
        }
        if let Some(x) = self.preserve_reasoning {
            f.push(("preserve_reasoning", Value::Bool(x)));
        }
        if let Some(x) = self.temperature {
            f.push(("temperature", Value::Float(x)));
        }
        if let Some(x) = self.top_p {
            f.push(("top_p", Value::Float(x)));
        }
        if let Some(x) = self.top_k {
            f.push(("top_k", Value::Int(x)));
        }
        if let Some(x) = self.repeat_penalty {
            f.push(("repeat_penalty", Value::Float(x)));
        }
        if let Some(x) = self.max_tokens {
            f.push(("max_tokens", Value::Int(x)));
        }
        if let Some(x) = self.max_context {
            f.push(("max_context", Value::Int(x)));
        }
        if let Some(x) = self.seed {
            f.push(("seed", Value::Int(x)));
        }
        if let Some(x) = self.concurrency {
            f.push(("concurrency", Value::Int(x)));
        }
        if let Some(x) = &self.description {
            f.push(("description", s(x)));
        }
        if let Some(x) = &self.instructions {
            f.push(("instructions", s(x)));
        }
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileSearchAccount {
    pub name: Option<String>,
    pub url: Option<String>,
    pub key: Option<String>,
}

impl FileSearchAccount {
    pub fn to_json(&self) -> Value {
        let mut f = Vec::new();
        if let Some(x) = &self.name {
            f.push(("name", s(x)));
        }
        if let Some(x) = &self.url {
            f.push(("url", s(x)));
        }
        if let Some(x) = &self.key {
            f.push(("key", s(x)));
        }
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileSearch {
    pub provider: Option<String>,
    pub paused: Option<bool>,
    pub max_hits: Option<i64>,
    pub max_chars: Option<i64>,
    pub timeout_s: Option<i64>,
    pub fetch_bridge: Option<String>,
    pub fetch_bridge_key: Option<String>,
    pub providers: Vec<FileSearchAccount>,
}

impl FileSearch {
    pub fn from_json(v: &Value) -> FileSearch {
        let mut providers = Vec::new();
        for item in v.get("providers").and_then(|p| p.as_arr()).unwrap_or(&[]) {
            providers.push(FileSearchAccount {
                name: item.opt_str("name"),
                url: item.opt_str("url"),
                key: item.opt_str("key"),
            });
        }
        FileSearch {
            provider: v.opt_str("provider"),
            paused: v.opt_bool("paused"),
            max_hits: v.opt_int("max_hits"),
            max_chars: v.opt_int("max_chars"),
            timeout_s: v.opt_int("timeout_s"),
            fetch_bridge: v.opt_str("fetch_bridge"),
            fetch_bridge_key: v.opt_str("fetch_bridge_key"),
            providers,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct File {
    pub listen: Option<String>,
    pub agents: Option<Vec<FileAgent>>,
    pub agent: Option<String>,
    pub permissions: Option<String>,
    pub toolset: Option<String>,
    pub tools: Option<Vec<String>>,
    pub compact_at: Option<f64>,
    pub shell: Option<String>,
    pub command_timeout_s: Option<i64>,
    pub background_after_s: Option<i64>,
    pub output_limit_bytes: Option<i64>,
    pub max_tool_calls: Option<i64>,
    pub subagent_wait: Option<bool>,
    pub search: Option<FileSearch>,
    pub projects: Option<Vec<String>>,
}

impl File {
    pub fn from_json(v: &Value) -> File {
        let agents = v.get("agents").map(|a| {
            a.as_arr()
                .unwrap_or(&[])
                .iter()
                .map(FileAgent::from_json)
                .collect()
        });
        let tools = v.get("tools").map(|_| str_list(v, "tools"));
        let projects = v.get("projects").map(|_| str_list(v, "projects"));
        File {
            listen: v.opt_str("listen"),
            agents,
            agent: v.opt_str("agent"),
            permissions: v.opt_str("permissions"),
            toolset: v.opt_str("toolset"),
            tools,
            compact_at: v.opt_float("compact_at"),
            shell: v.opt_str("shell"),
            command_timeout_s: v.opt_int("command_timeout_s"),
            background_after_s: v.opt_int("background_after_s"),
            output_limit_bytes: v.opt_int("output_limit_bytes"),
            max_tool_calls: v.opt_int("max_tool_calls"),
            subagent_wait: v.opt_bool("subagent_wait"),
            search: v.get("search").map(FileSearch::from_json),
            projects,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut f: Vec<(&str, Value)> = Vec::new();
        if let Some(x) = &self.listen {
            f.push(("listen", s(x)));
        }
        if let Some(list) = &self.agents {
            f.push((
                "agents",
                Value::Arr(list.iter().map(|a| a.to_json()).collect()),
            ));
        }
        if let Some(x) = &self.agent {
            f.push(("agent", s(x)));
        }
        if let Some(x) = &self.permissions {
            f.push(("permissions", s(x)));
        }
        if let Some(x) = &self.toolset {
            f.push(("toolset", s(x)));
        }
        if let Some(list) = &self.tools {
            if !list.is_empty() {
                f.push(("tools", Value::Arr(list.iter().map(|t| s(t)).collect())));
            }
        }
        if let Some(x) = self.compact_at {
            f.push(("compact_at", Value::Float(x)));
        }
        if let Some(x) = &self.shell {
            f.push(("shell", s(x)));
        }
        if let Some(x) = self.command_timeout_s {
            f.push(("command_timeout_s", Value::Int(x)));
        }
        if let Some(x) = self.background_after_s {
            f.push(("background_after_s", Value::Int(x)));
        }
        if let Some(x) = self.output_limit_bytes {
            f.push(("output_limit_bytes", Value::Int(x)));
        }
        if let Some(x) = self.max_tool_calls {
            f.push(("max_tool_calls", Value::Int(x)));
        }
        if let Some(x) = self.subagent_wait {
            f.push(("subagent_wait", Value::Bool(x)));
        }
        if let Some(block) = &self.search {
            let mut bf = Vec::new();
            if let Some(x) = &block.provider {
                bf.push(("provider", s(x)));
            }
            if let Some(x) = block.paused {
                bf.push(("paused", Value::Bool(x)));
            }
            if let Some(x) = block.max_hits {
                bf.push(("max_hits", Value::Int(x)));
            }
            if let Some(x) = block.max_chars {
                bf.push(("max_chars", Value::Int(x)));
            }
            if let Some(x) = block.timeout_s {
                bf.push(("timeout_s", Value::Int(x)));
            }
            if let Some(x) = &block.fetch_bridge {
                bf.push(("fetch_bridge", s(x)));
            }
            if let Some(x) = &block.fetch_bridge_key {
                bf.push(("fetch_bridge_key", s(x)));
            }
            bf.push((
                "providers",
                Value::Arr(block.providers.iter().map(|a| a.to_json()).collect()),
            ));
            f.push(("search", obj(bf)));
        }
        f.push((
            "projects",
            Value::Arr(
                self.projects
                    .clone()
                    .unwrap_or_default()
                    .iter()
                    .map(|p| s(p))
                    .collect(),
            ),
        ));
        obj(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub calls: Vec<String>,
    pub url: String,
    pub key: String,
    pub protocol: String,
    pub model: String,
    pub effort: String,
    pub preserve_reasoning: bool,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<i64>,
    pub repeat_penalty: Option<f64>,
    pub max_tokens: Option<i64>,
    pub max_context: Option<i64>,
    pub seed: Option<i64>,
    pub concurrency: i64,
    pub description: String,
    pub instructions: String,
}

impl Agent {
    /// The agent's override wins; a server-report source is the fallback;
    /// zero means unknown and no limit.
    pub fn window(&self, reported: i64, source: &str) -> (i64, String) {
        if let Some(m) = self.max_context {
            if m > 0 {
                return (m, "agent".into());
            }
        }
        if reported > 0 {
            return (reported, source.to_string());
        }
        (0, String::new())
    }
}

pub fn default_agent() -> Agent {
    Agent {
        enabled: true,
        protocol: llm::default_protocol(),
        effort: llm::EFFORT_MEDIUM.into(),
        preserve_reasoning: true,
        concurrency: DEFAULT_CONCURRENCY,
        ..Default::default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchAccount {
    pub name: String,
    pub url: String,
    pub key: String,
}

#[derive(Debug, Clone)]
pub struct Search {
    pub provider: String,
    pub paused: bool,
    pub max_hits: i64,
    pub max_chars: i64,
    pub timeout: Duration,
    pub fetch_bridge: String,
    pub fetch_bridge_key: String,
    pub accounts: Vec<SearchAccount>,
}

impl Default for Search {
    fn default() -> Self {
        Search {
            provider: String::new(),
            paused: false,
            max_hits: DEFAULT_SEARCH_MAX_HITS,
            max_chars: DEFAULT_SEARCH_MAX_CHARS,
            timeout: Duration::from_secs(DEFAULT_SEARCH_TIMEOUT_S as u64),
            fetch_bridge: String::new(),
            fetch_bridge_key: String::new(),
            accounts: default_search_accounts(),
        }
    }
}

pub fn default_search_accounts() -> Vec<SearchAccount> {
    search::NAMES
        .iter()
        .map(|n| SearchAccount {
            name: n.to_string(),
            url: search::default_url(n),
            key: String::new(),
        })
        .collect()
}

impl Search {
    pub fn account(&self) -> Option<&SearchAccount> {
        if self.provider.is_empty() {
            return None;
        }
        self.accounts.iter().find(|a| a.name == self.provider)
    }

    pub fn enabled(&self) -> bool {
        if self.paused || self.provider.is_empty() || !search::valid_name(&self.provider) {
            return false;
        }
        let Some(a) = self.account() else {
            return false;
        };
        if search::requires_key(&self.provider) {
            !a.key.is_empty()
        } else {
            !a.url.is_empty()
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: String,
    pub agents: Vec<Agent>,
    pub agent_id: String,
    pub mode: String,
    pub toolset: String,
    pub tools: Vec<String>,
    pub compact_at: f64,
    pub shell: String,
    pub command_timeout: Duration,
    pub background_after: Duration,
    pub output_limit_bytes: i64,
    pub max_tool_calls: i64,
    pub subagent_wait: bool,
    pub search: Search,
    pub projects: Vec<String>,
}

impl Config {
    pub fn agent(&self) -> Option<&Agent> {
        self.agent_by_id(&self.agent_id)
    }

    pub fn agent_by_id(&self, id: &str) -> Option<&Agent> {
        if id.is_empty() {
            return None;
        }
        self.agents.iter().find(|a| a.id == id)
    }

    pub fn clone_config(&self) -> Config {
        self.clone()
    }
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        if let Ok(sh) = std::env::var("ComSpec") {
            if !sh.is_empty() {
                return sh;
            }
        }
        "cmd.exe".to_string()
    }
    #[cfg(not(windows))]
    {
        if let Ok(sh) = std::env::var("SHELL") {
            if sh.starts_with('/') && is_executable_file(&sh) {
                return sh;
            }
        }
        "/bin/sh".to_string()
    }
}

#[cfg(unix)]
fn is_executable_file(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &str) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file())
        .unwrap_or(false)
}

pub fn defaults() -> Config {
    Config {
        listen: DEFAULT_LISTEN.into(),
        agents: Vec::new(),
        agent_id: String::new(),
        mode: MODE_ASK.into(),
        toolset: TOOLSET_FULL.into(),
        tools: Vec::new(),
        compact_at: 0.8,
        shell: default_shell(),
        command_timeout: Duration::from_secs(120),
        background_after: Duration::from_secs(30),
        output_limit_bytes: 16384,
        max_tool_calls: 50,
        subagent_wait: false,
        search: Search::default(),
        projects: Vec::new(),
    }
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn fmt_float(f: f64) -> String {
    if f == f.trunc() && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{}", f)
    }
}

impl File {
    /// Fold the file over the defaults. Out-of-range values fall back with a note.
    pub fn resolve(&self, d: Config) -> (Config, Vec<String>) {
        let mut c = d.clone();
        let mut notes: Vec<String> = Vec::new();
        let mut note = |msg: String| notes.push(msg);

        if let Some(v) = &self.listen {
            if valid_listen(v) {
                c.listen = v.clone();
            } else {
                note(format!(
                    "listen {} is not a host:port with a port from 1 to 65535, using {}",
                    quote(v),
                    d.listen
                ));
            }
        }
        c.agents = resolve_agents(self.agents.as_deref(), &mut note);
        if let Some(a) = &self.agent {
            c.agent_id = a.clone();
        }
        if c.agent_by_id(&c.agent_id).is_none() && !c.agent_id.is_empty() {
            note(format!(
                "agent {} is not in the agent list",
                quote(&c.agent_id)
            ));
            c.agent_id.clear();
        }
        let enabled = match c.agent_by_id(&c.agent_id) {
            Some(a) => a.enabled,
            None => false,
        };
        if !enabled {
            c.agent_id = first_enabled(&c.agents);
        }
        if let Some(v) = &self.permissions {
            if valid_mode(v) {
                c.mode = v.clone();
            } else {
                note(format!(
                    "permissions {} is not ask, allowlist or full, using ask",
                    quote(v)
                ));
            }
        }
        if let Some(v) = &self.toolset {
            if valid_toolset(v) {
                c.toolset = v.clone();
            } else {
                note(format!(
                    "toolset {} is not {}, using full",
                    quote(v),
                    TOOLSET_NAMES
                ));
            }
        }
        c.tools = self.tools.clone().unwrap_or_default();
        if c.toolset == TOOLSET_CUSTOM && c.tools.is_empty() {
            note("toolset custom names no tools, using full".to_string());
            c.toolset = TOOLSET_FULL.into();
        }
        if let Some(v) = self.compact_at {
            if (0.05..=0.95).contains(&v) {
                c.compact_at = v;
            } else {
                note(format!(
                    "compact_at {} is outside 0.05 to 0.95, using 0.8",
                    fmt_float(v)
                ));
            }
        }
        if let Some(v) = &self.shell {
            let valid = if cfg!(windows) {
                std::path::Path::new(v).is_absolute()
                    || matches!(
                        v.to_ascii_lowercase().as_str(),
                        "cmd" | "cmd.exe" | "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
                    )
            } else {
                v.starts_with('/')
            };
            if valid {
                c.shell = v.clone();
            } else {
                let fallback = default_shell();
                note(format!(
                    "shell {} is not an absolute path, using {}",
                    quote(v),
                    fallback
                ));
                c.shell = fallback;
            }
        }
        if let Some(v) = self.command_timeout_s {
            if (1..=3600).contains(&v) {
                c.command_timeout = Duration::from_secs(v as u64);
            } else {
                note(format!(
                    "command_timeout_s {} is outside 1 to 3600, using 120",
                    v
                ));
            }
        }
        if let Some(v) = self.background_after_s {
            if (0..=3600).contains(&v) {
                c.background_after = Duration::from_secs(v as u64);
            } else {
                note(format!(
                    "background_after_s {} is outside 0 to 3600, using 30",
                    v
                ));
            }
        }
        if let Some(v) = self.output_limit_bytes {
            if (1024..=4_194_304).contains(&v) {
                c.output_limit_bytes = v;
            } else {
                note(format!(
                    "output_limit_bytes {} is outside 1024 to 4194304, using 16384",
                    v
                ));
            }
        }
        if let Some(v) = self.max_tool_calls {
            if (0..=1000).contains(&v) {
                c.max_tool_calls = v;
            } else {
                note(format!(
                    "max_tool_calls {} is outside 0 to 1000, using 50",
                    v
                ));
            }
        }
        if let Some(v) = self.subagent_wait {
            c.subagent_wait = v;
        }
        c.search = resolve_search(self.search.as_ref(), &d.search, &mut note);
        if let Some(projects) = &self.projects {
            let mut seen = Vec::new();
            let mut keep = Vec::new();
            for p in projects {
                if !p.starts_with('/') {
                    note(format!(
                        "project {} is not an absolute path, dropped",
                        quote(p)
                    ));
                    continue;
                }
                let clean = clean_path(p);
                if seen.contains(&clean) {
                    continue;
                }
                seen.push(clean.clone());
                keep.push(clean);
            }
            c.projects = keep;
        }
        (c, notes)
    }

    /// The inverse of resolve: every field written.
    pub fn from_config(c: &Config) -> File {
        let mut saccounts = Vec::new();
        for a in &c.search.accounts {
            saccounts.push(FileSearchAccount {
                name: Some(a.name.clone()),
                url: Some(a.url.clone()),
                key: Some(a.key.clone()),
            });
        }
        let mut block = FileSearch {
            provider: Some(c.search.provider.clone()),
            paused: Some(c.search.paused),
            max_hits: Some(c.search.max_hits),
            max_chars: Some(c.search.max_chars),
            timeout_s: Some(c.search.timeout.as_secs() as i64),
            fetch_bridge: if c.search.fetch_bridge.is_empty() {
                None
            } else {
                Some(c.search.fetch_bridge.clone())
            },
            fetch_bridge_key: if c.search.fetch_bridge_key.is_empty() {
                None
            } else {
                Some(c.search.fetch_bridge_key.clone())
            },
            providers: saccounts,
        };
        let _ = &mut block;
        let agents: Vec<FileAgent> = c
            .agents
            .iter()
            .map(|a| FileAgent {
                id: Some(a.id.clone()),
                name: Some(a.name.clone()),
                enabled: Some(a.enabled),
                calls: if a.calls.is_empty() {
                    None
                } else {
                    Some(a.calls.clone())
                },
                url: Some(a.url.clone()),
                key: Some(a.key.clone()),
                protocol: Some(a.protocol.clone()),
                model: Some(a.model.clone()),
                effort: Some(a.effort.clone()),
                preserve_reasoning: Some(a.preserve_reasoning),
                temperature: a.temperature,
                top_p: a.top_p,
                top_k: a.top_k,
                repeat_penalty: a.repeat_penalty,
                max_tokens: a.max_tokens,
                max_context: a.max_context,
                seed: a.seed,
                concurrency: Some(a.concurrency),
                description: Some(a.description.clone()),
                instructions: Some(a.instructions.clone()),
            })
            .collect();
        File {
            listen: Some(c.listen.clone()),
            agents: Some(agents),
            agent: Some(c.agent_id.clone()),
            permissions: Some(c.mode.clone()),
            toolset: Some(c.toolset.clone()),
            tools: if c.tools.is_empty() {
                None
            } else {
                Some(c.tools.clone())
            },
            compact_at: Some(c.compact_at),
            shell: Some(c.shell.clone()),
            command_timeout_s: Some(c.command_timeout.as_secs() as i64),
            background_after_s: Some(c.background_after.as_secs() as i64),
            output_limit_bytes: Some(c.output_limit_bytes),
            max_tool_calls: Some(c.max_tool_calls),
            subagent_wait: Some(c.subagent_wait),
            search: Some(block),
            projects: Some(c.projects.clone()),
        }
    }
}

fn resolve_agents(in_list: Option<&[FileAgent]>, note: &mut dyn FnMut(String)) -> Vec<Agent> {
    let Some(list) = in_list else {
        return Vec::new();
    };
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<Agent> = Vec::new();
    for f in list {
        let mut a = default_agent();
        if let Some(v) = &f.name {
            a.name = v.trim().to_string();
        }
        if let Some(v) = &f.id {
            a.id = v.trim().to_string();
        }
        if a.id.is_empty() {
            a.id = new_agent_id();
            note(format!(
                "agent {} had no id, using {}",
                quote(&a.name),
                a.id
            ));
        }
        if seen.contains(&a.id) {
            note(format!(
                "agent {} repeats id {}, dropped",
                quote(&a.name),
                a.id
            ));
            continue;
        }
        seen.push(a.id.clone());
        if a.name.is_empty() {
            a.name = "Agent".into();
            note(format!("agent {} has no name, using \"Agent\"", a.id));
        }
        if let Some(v) = f.enabled {
            a.enabled = v;
        }
        if let Some(v) = &f.calls {
            a.calls = v.clone();
        }
        if let Some(v) = &f.url {
            if !v.trim().is_empty() {
                if let Some(valid) = valid_address(v) {
                    a.url = valid;
                } else {
                    note(format!(
                        "agent {} address {} is not an http or https URL with a host, clearing it",
                        quote(&a.name),
                        quote(v)
                    ));
                }
            }
        }
        if let Some(v) = &f.key {
            a.key = v.clone();
        }
        if let Some(v) = &f.protocol {
            if llm::valid_protocol(v) {
                a.protocol = v.clone();
            } else {
                note(format!(
                    "agent {} protocol {} is not {}, using {}",
                    quote(&a.name),
                    quote(v),
                    llm::protocol_names(),
                    a.protocol
                ));
            }
        }
        if let Some(v) = &f.model {
            a.model = v.clone();
        }
        if let Some(v) = &f.effort {
            if llm::valid_effort(v) {
                a.effort = v.clone();
            } else {
                note(format!(
                    "agent {} effort {} is not {}, using medium",
                    quote(&a.name),
                    quote(v),
                    llm::EFFORT_NAMES
                ));
            }
        }
        if let Some(v) = f.preserve_reasoning {
            a.preserve_reasoning = v;
        }
        if let Some(v) = f.temperature {
            if (0.0..=2.0).contains(&v) {
                a.temperature = Some(v);
            } else {
                note(format!(
                    "agent {} temperature {} is outside 0 to 2, leaving it to the model server",
                    quote(&a.name),
                    fmt_float(v)
                ));
            }
        }
        if let Some(v) = f.top_p {
            if (0.0..=1.0).contains(&v) {
                a.top_p = Some(v);
            } else {
                note(format!(
                    "agent {} top_p {} is outside 0 to 1, leaving it to the model server",
                    quote(&a.name),
                    fmt_float(v)
                ));
            }
        }
        if let Some(v) = f.top_k {
            if (0..=1000).contains(&v) {
                a.top_k = Some(v);
            } else {
                note(format!(
                    "agent {} top_k {} is outside 0 to 1000, leaving it to the model server",
                    quote(&a.name),
                    v
                ));
            }
        }
        if let Some(v) = f.repeat_penalty {
            if (0.0..=2.0).contains(&v) {
                a.repeat_penalty = Some(v);
            } else {
                note(format!(
                    "agent {} repeat_penalty {} is outside 0 to 2, leaving it to the model server",
                    quote(&a.name),
                    fmt_float(v)
                ));
            }
        }
        if let Some(v) = f.max_tokens {
            if (1..=1_000_000).contains(&v) {
                a.max_tokens = Some(v);
            } else {
                note(format!(
                    "agent {} max_tokens {} is outside 1 to 1000000, leaving it to the model server",
                    quote(&a.name),
                    v
                ));
            }
        }
        if let Some(v) = f.max_context {
            if (CONTEXT_FLOOR..=CONTEXT_CEILING).contains(&v) {
                a.max_context = Some(v);
            } else {
                note(format!(
                    "agent {} max_context {} is outside {} to {}, taking what the model server reports",
                    quote(&a.name),
                    v,
                    CONTEXT_FLOOR,
                    CONTEXT_CEILING
                ));
            }
        }
        if let Some(v) = f.seed {
            a.seed = Some(v);
        }
        if let Some(v) = f.concurrency {
            if (1..=MAX_CONCURRENCY).contains(&v) {
                a.concurrency = v;
            } else {
                note(format!(
                    "agent {} concurrency {} is outside 1 to {}, using {}",
                    quote(&a.name),
                    v,
                    MAX_CONCURRENCY,
                    DEFAULT_CONCURRENCY
                ));
            }
        }
        if let Some(v) = &f.description {
            a.description = cut_line(v, MAX_DESCRIPTION);
        }
        if let Some(v) = &f.instructions {
            a.instructions = v.trim().to_string();
        }
        out.push(a);
    }
    let known: Vec<String> = out.iter().map(|a| a.id.clone()).collect();
    for a in &mut out {
        if a.calls.is_empty() {
            continue;
        }
        let mut keep = Vec::new();
        for id in &a.calls {
            if known.contains(id) {
                keep.push(id.clone());
            } else {
                note(format!(
                    "agent {} calls unknown agent {}, dropped",
                    quote(&a.name),
                    id
                ));
            }
        }
        a.calls = keep;
    }
    out
}

fn cut_line(text: &str, n: usize) -> String {
    let line = text
        .trim()
        .split('\n')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if line.chars().count() > n {
        line.chars().take(n).collect::<String>().trim().to_string()
    } else {
        line
    }
}

fn resolve_search(f: Option<&FileSearch>, d: &Search, note: &mut dyn FnMut(String)) -> Search {
    let mut c = d.clone();
    let Some(f) = f else {
        return c;
    };
    if let Some(p) = &f.provider {
        if p.is_empty() {
            c.provider.clear();
        } else if search::valid_name(p) {
            c.provider = p.clone();
        } else {
            note(format!(
                "provider {} is not in the list of allowed providers, leaving search off",
                quote(p)
            ));
            c.provider.clear();
        }
    }
    if let Some(v) = f.paused {
        c.paused = v;
    }
    if let Some(v) = f.max_hits {
        if (1..=MAX_SEARCH_MAX_HITS).contains(&v) {
            c.max_hits = v;
        } else {
            note(format!(
                "max_hits {} is outside 1 to {}, using {}",
                v, MAX_SEARCH_MAX_HITS, DEFAULT_SEARCH_MAX_HITS
            ));
            c.max_hits = d.max_hits;
        }
    }
    if let Some(v) = f.max_chars {
        if (MIN_SEARCH_MAX_CHARS..=MAX_SEARCH_MAX_CHARS).contains(&v) {
            c.max_chars = v;
        } else {
            note(format!(
                "max_chars {} is outside {} to {}, using {}",
                v, MIN_SEARCH_MAX_CHARS, MAX_SEARCH_MAX_CHARS, DEFAULT_SEARCH_MAX_CHARS
            ));
            c.max_chars = d.max_chars;
        }
    }
    if let Some(v) = f.timeout_s {
        if (1..=MAX_SEARCH_TIMEOUT_S).contains(&v) {
            c.timeout = Duration::from_secs(v as u64);
        } else {
            note(format!(
                "timeout_s {} is outside 1 to {}, using {}",
                v, MAX_SEARCH_TIMEOUT_S, DEFAULT_SEARCH_TIMEOUT_S
            ));
            c.timeout = d.timeout;
        }
    }
    if let Some(v) = &f.fetch_bridge {
        if !v.trim().is_empty() {
            if let Some(valid) = valid_address(v) {
                c.fetch_bridge = valid;
            } else {
                note(format!(
                    "fetch_bridge {} is not an http or https URL with a host, ignoring it",
                    quote(v)
                ));
            }
        }
    }
    if let Some(v) = &f.fetch_bridge_key {
        c.fetch_bridge_key = v.clone();
    }
    let mut accounts: Vec<SearchAccount> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for fa in &f.providers {
        let name = fa.name.clone().unwrap_or_default();
        if !search::valid_name(&name) {
            note(format!(
                "search account {} is not in the list of allowed providers, dropped",
                quote(&name)
            ));
            continue;
        }
        if seen.contains(&name) {
            note(format!(
                "search account {} appears twice, keeping the first",
                quote(&name)
            ));
            continue;
        }
        seen.push(name.clone());
        let mut a = SearchAccount {
            name: name.clone(),
            url: search::default_url(&name),
            key: String::new(),
        };
        if let Some(u) = &fa.url {
            if !u.trim().is_empty() {
                if let Some(valid) = valid_address(u) {
                    a.url = valid;
                } else {
                    note(format!(
                        "search account {} address {} is not an http or https URL with a host, using {}",
                        quote(&name),
                        quote(u),
                        a.url
                    ));
                }
            }
        }
        if let Some(k) = &fa.key {
            a.key = k.clone();
        }
        accounts.push(a);
    }
    for n in search::NAMES {
        if !seen.iter().any(|s| s == n) {
            accounts.push(SearchAccount {
                name: n.to_string(),
                url: search::default_url(n),
                key: String::new(),
            });
        }
    }
    c.accounts = accounts;
    c
}

fn first_enabled(agents: &[Agent]) -> String {
    agents
        .iter()
        .find(|a| a.enabled)
        .map(|a| a.id.clone())
        .unwrap_or_default()
}

fn valid_listen(s: &str) -> bool {
    // Host:port, matching net.SplitHostPort's acceptance of an IPv6 literal.
    if let Some(rest) = s.strip_prefix('[') {
        let Some((_, after)) = rest.split_once(']') else {
            return false;
        };
        let Some(port) = after.strip_prefix(':') else {
            return false;
        };
        if port.is_empty() {
            return false;
        }
        return port_ok(port);
    }
    let Some((_, port)) = s.rsplit_once(':') else {
        return false;
    };
    if port.contains(':') {
        return false;
    }
    port_ok(port)
}

fn port_ok(port: &str) -> bool {
    match port.parse::<i64>() {
        Ok(n) => (1..=65535).contains(&n),
        Err(_) => false,
    }
}

fn clean_path(p: &str) -> String {
    let mut out = String::from(p);
    while out.ends_with('/') && out.len() > 1 {
        out.pop();
    }
    out
}

/// An address the harness can reach, trimmed of its trailing slash.
pub fn valid_address(raw: &str) -> Option<String> {
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    Some(raw.trim_end_matches('/').to_string())
}

/// Mint an id for an agent: agt_ plus 16 base32 characters.
pub fn new_agent_id() -> String {
    let mut buf = [0u8; 10];
    if crate::fill_random(&mut buf).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            ^ (std::process::id() as u128);
        buf.copy_from_slice(&nanos.to_le_bytes()[..10]);
    }
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::from("agt_");
    let mut bits: u32 = 0;
    let mut acc: u32 = 0;
    for b in buf {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 && out.len() < 20 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    if out.len() < 20 {
        while out.len() < 20 {
            out.push('a');
        }
    }
    out.truncate(20);
    out
}

pub fn encode_file(f: &File) -> String {
    json::write_indent(&f.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_usable() {
        let c = defaults();
        assert_eq!(c.listen, "127.0.0.1:7333");
        assert_eq!(c.compact_at, 0.8);
        assert_eq!(c.max_tool_calls, 50);
        assert!(!c.search.enabled());
        assert!(!valid_toolset("nope") && valid_toolset("custom"));
        assert!(valid_mode("ask") && valid_mode("allowlist") && valid_mode("full"));
        assert!(!valid_mode("nope"));
        assert!(valid_work_mode("plan") && valid_work_mode("execute"));
    }

    #[test]
    fn resolve_clamps_out_of_range_with_a_note() {
        let f = File {
            compact_at: Some(9.0),
            permissions: Some("nope".into()),
            toolset: Some("nope".into()),
            command_timeout_s: Some(0),
            ..Default::default()
        };
        let (c, notes) = f.resolve(defaults());
        assert_eq!(c.compact_at, 0.8);
        assert_eq!(c.mode, "ask");
        assert_eq!(c.toolset, "full");
        assert_eq!(c.command_timeout, Duration::from_secs(120));
        assert!(notes.iter().any(|n| n.contains("compact_at")));
        assert!(notes.iter().any(|n| n.contains("permissions")));
    }

    #[test]
    fn round_trips_a_config_file() {
        let mut c = defaults();
        let mut a = default_agent();
        a.id = new_agent_id();
        a.name = "Alpha".into();
        a.url = "http://127.0.0.1:8080".into();
        a.model = "m".into();
        c.agents.push(a);
        c.agent_id = c.agents[0].id.clone();
        let f = File::from_config(&c);
        let v = f.to_json();
        let text = json::write_indent(&v);
        let back = File::from_json(&json::parse(&text).unwrap());
        let (c2, notes) = back.resolve(defaults());
        assert!(notes.is_empty(), "notes: {:?}", notes);
        assert_eq!(c2.listen, c.listen);
        assert_eq!(c2.agents.len(), 1);
        assert_eq!(c2.agents[0].name, "Alpha");
        assert_eq!(c2.agent_id, c.agent_id);
    }

    #[test]
    fn mints_agent_ids() {
        let id = new_agent_id();
        assert!(id.starts_with("agt_"));
        assert_eq!(id.len(), 20);
        assert_ne!(id, new_agent_id());
    }

    #[test]
    fn drops_unknown_call_ids() {
        let f = File {
            agents: Some(vec![
                FileAgent {
                    id: Some("a".into()),
                    name: Some("A".into()),
                    calls: Some(vec!["a".into(), "ghost".into()]),
                    ..Default::default()
                },
                FileAgent {
                    id: Some("b".into()),
                    name: Some("B".into()),
                    enabled: Some(false),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };
        let (c, notes) = f.resolve(defaults());
        assert_eq!(c.agents[0].calls, vec!["a"]);
        assert!(notes.iter().any(|n| n.contains("ghost")));
        assert_eq!(c.agent_id, "a");
        assert!(valid_address("https://x.y/").is_some());
        assert!(valid_address("ftp://x").is_none());
    }
}
