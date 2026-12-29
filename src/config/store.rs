//! Store holds the resolved configuration and the allowlist and is the only
//! writer of the two files. All methods are safe for concurrent use.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use crate::config::config::{self, Agent, Config, File};
use crate::config::mcp::{self, MCPServer};
use crate::config::paths::Paths;
use crate::json;
use crate::llm;
use crate::Result as CrateResult;

pub const NO_SUCH_AGENT: &str = "No agent with that id: it may have been deleted";

struct Inner {
    cfg: Config,
    allow: BTreeMap<String, Vec<String>>,
    notes: Vec<String>,
    mcp: Vec<MCPServer>,
    mcp_notes: Vec<String>,
    // Last raw file text seen, so external edits to the JSON files reload into
    // memory on the next poll instead of being ignored until a restart.
    seen_config: String,
    seen_allow: String,
    seen_mcp: String,
}

pub struct Store {
    paths: Paths,
    inner: Mutex<Inner>,
}

/// Read both files, defaulting whatever is absent and writing the result back.
pub fn open(p: Paths) -> CrateResult<Store> {
    let mut file = File::default();
    match std::fs::read_to_string(&p.config) {
        Ok(raw) => {
            let v = json::parse(&raw).map_err(|e| {
                format!(
                    "Read {}: {}: fix the JSON or delete the file to start from defaults",
                    p.config.display(),
                    e
                )
            })?;
            file = File::from_json(&v);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Read {}: {}", p.config.display(), e).into()),
    }
    let (cfg, notes) = file.resolve(config::defaults());

    let mut allow: BTreeMap<String, Vec<String>> = BTreeMap::new();
    match std::fs::read_to_string(&p.allowlist) {
        Ok(raw) => {
            let v = json::parse(&raw).map_err(|e| {
                format!(
                    "Read {}: {}: fix the JSON or delete the file to start with no rules",
                    p.allowlist.display(),
                    e
                )
            })?;
            for (project, prefixes) in v.obj_or_empty() {
                let list: Vec<String> = prefixes
                    .as_arr()
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|x| x.str().map(|s| s.to_string()))
                    .collect();
                allow.insert(project.clone(), normalise_prefixes(&list));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Read {}: {}", p.allowlist.display(), e).into()),
    }

    let file_mcp = mcp::read_mcp(&p.mcp)?;
    let (mcp_servers, mcp_notes) = mcp::resolve_mcp(file_mcp);

    let store = Store {
        paths: p.clone(),
        inner: Mutex::new(Inner {
            cfg,
            allow,
            notes,
            mcp: mcp_servers,
            mcp_notes,
            seen_config: String::new(),
            seen_allow: String::new(),
            seen_mcp: String::new(),
        }),
    };
    {
        let mut held = store.inner.lock().unwrap();
        let cfg_text = write_config(&p, &held.cfg)?;
        let allow_text = allow_text(&held.allow);
        crate::config::write_atomic(&p.allowlist, allow_text.as_bytes(), 0o600)
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
        held.seen_config = cfg_text;
        held.seen_allow = allow_text;
        held.seen_mcp = mcp_text(&held.mcp);
    }
    Ok(store)
}

fn write_config(p: &Paths, c: &Config) -> CrateResult<String> {
    let f = File::from_config(c);
    let text = config::encode_file(&f) + "\n";
    crate::config::write_atomic(&p.config, text.as_bytes(), 0o600)
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
    Ok(text)
}

fn allow_text(allow: &BTreeMap<String, Vec<String>>) -> String {
    let mut kept = Vec::new();
    for (k, v) in allow {
        if !v.is_empty() {
            kept.push((
                k.as_str(),
                json::Value::Arr(v.iter().map(|x| json::s(x)).collect()),
            ));
        }
    }
    json::write_indent(&json::obj(kept)) + "\n"
}

fn mcp_text(servers: &[MCPServer]) -> String {
    let file = mcp::file_mcp_from(servers);
    json::write_indent(&mcp::file_mcp_to_json(&file)) + "\n"
}

fn persist_allow(p: &Paths, allow: &BTreeMap<String, Vec<String>>) -> CrateResult<()> {
    let text = allow_text(allow);
    crate::config::write_atomic(&p.allowlist, text.as_bytes(), 0o600).map_err(|e| e.into())
}

impl Store {
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn config(&self) -> Config {
        self.inner.lock().unwrap().cfg.clone()
    }

    pub fn notes(&self) -> Vec<String> {
        let held = self.inner.lock().unwrap();
        let mut out = held.notes.clone();
        out.extend(held.mcp_notes.clone());
        out
    }

    /// Apply fn to a copy, validate, persist under the lock.
    pub fn update(&self, f: impl FnOnce(&mut Config)) -> CrateResult<Config> {
        let mut held = self.inner.lock().unwrap();
        let mut next = held.cfg.clone();
        f(&mut next);
        let file = File::from_config(&next);
        let (resolved, notes) = file.resolve(config::defaults());
        let text = match write_config(&self.paths, &resolved) {
            Ok(t) => t,
            Err(e) => return Err(e),
        };
        held.cfg = resolved.clone();
        held.notes = notes;
        held.seen_config = text;
        Ok(resolved)
    }

    /// Re-read config.json, allowlist.json and mcp.json when their bytes on
    /// disk changed outside the API. Returns true when any state was reloaded.
    pub fn reload_if_changed(&self) -> bool {
        let mut held = self.inner.lock().unwrap();
        let mut changed = false;
        if let Ok(raw) = std::fs::read_to_string(&self.paths.config) {
            if raw != held.seen_config {
                held.seen_config = raw.clone();
                if let Ok(v) = json::parse(&raw) {
                    let file = File::from_json(&v);
                    let (cfg, notes) = file.resolve(config::defaults());
                    held.cfg = cfg;
                    held.notes = notes;
                    changed = true;
                }
            }
        }
        if let Ok(raw) = std::fs::read_to_string(&self.paths.allowlist) {
            if raw != held.seen_allow {
                held.seen_allow = raw.clone();
                if let Ok(v) = json::parse(&raw) {
                    let mut allow: BTreeMap<String, Vec<String>> = BTreeMap::new();
                    for (project, prefixes) in v.obj_or_empty() {
                        let list: Vec<String> = prefixes
                            .as_arr()
                            .unwrap_or(&[])
                            .iter()
                            .filter_map(|x| x.str().map(|s| s.to_string()))
                            .collect();
                        allow.insert(project.clone(), normalise_prefixes(&list));
                    }
                    held.allow = allow;
                    changed = true;
                }
            }
        }
        if let Ok(raw) = std::fs::read_to_string(&self.paths.mcp) {
            if raw != held.seen_mcp {
                held.seen_mcp = raw.clone();
                if let Ok(file) = mcp::read_mcp(&self.paths.mcp) {
                    let (servers, notes) = mcp::resolve_mcp(file);
                    held.mcp = servers;
                    held.mcp_notes = notes;
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn allowlist(&self, project: &str) -> Vec<String> {
        self.inner
            .lock()
            .unwrap()
            .allow
            .get(project)
            .cloned()
            .unwrap_or_default()
    }

    /// Report the most specific stored prefix covering command, at a word
    /// boundary.
    pub fn allow_match(&self, project: &str, command: &str) -> Option<String> {
        let cmd = normalise_command(command);
        if cmd.is_empty() {
            return None;
        }
        let held = self.inner.lock().unwrap();
        for p in held.allow.get(project)? {
            if cmd == *p {
                return Some(p.clone());
            }
            if cmd.starts_with(p.as_str()) && cmd.len() > p.len() && cmd.as_bytes()[p.len()] == b' '
            {
                return Some(p.clone());
            }
        }
        None
    }

    pub fn add_allow(&self, project: &str, prefix: &str) -> CrateResult<()> {
        let p = normalise_command(prefix);
        if p.is_empty() {
            return Err("The rule is empty: type the command prefix to allow".into());
        }
        let mut held = self.inner.lock().unwrap();
        let list = held.allow.entry(project.to_string()).or_default();
        if list.contains(&p) {
            return Ok(());
        }
        list.push(p);
        *list = normalise_prefixes(&list.clone());
        persist_allow(&self.paths, &held.allow)?;
        held.seen_allow = allow_text(&held.allow);
        Ok(())
    }

    pub fn remove_allow(&self, project: &str, prefix: &str) -> CrateResult<()> {
        let p = normalise_command(prefix);
        let mut held = self.inner.lock().unwrap();
        let list = held.allow.entry(project.to_string()).or_default();
        list.retain(|x| x != &p);
        let snapshot = held.allow.clone();
        persist_allow(&self.paths, &snapshot)?;
        held.seen_allow = allow_text(&held.allow);
        Ok(())
    }

    /// Turn a path into the canonical form used as the path guard root and
    /// allowlist key.
    pub fn add_project(&self, path: &str) -> CrateResult<Config> {
        let real = match resolve_project(path) {
            Ok(r) => r,
            Err(e) => return Err(e.into()),
        };
        if self.config().projects.contains(&real) {
            return Err(format!("{} is already in the project list", real).into());
        }
        self.update(|c| {
            c.projects.insert(0, real.clone());
        })
    }

    pub fn remove_project(&self, path: &str) -> CrateResult<Config> {
        let cleaned = clean_path(path);
        let real = resolve_project(path).unwrap_or_else(|_| cleaned.clone());
        self.update(|c| {
            c.projects.retain(|p| p != &real && p != &cleaned);
        })
    }

    pub fn reorder_projects(&self, paths: &[String]) -> CrateResult<Config> {
        let current = self.config().projects;
        if !same_set(paths, &current) {
            return Err("The order does not name every project exactly once: refetch the list and try again".into());
        }
        let paths = paths.to_vec();
        self.update(|c| {
            c.projects = paths.clone();
        })
    }

    pub fn has_project(&self, path: &str) -> bool {
        self.config().projects.iter().any(|p| p == path)
    }

    pub fn add_agent(&self, mut a: Agent) -> CrateResult<(Config, Agent)> {
        a.name = a.name.trim().to_string();
        if a.name.is_empty() {
            return Err("Name the agent: an agent needs a name".into());
        }
        self.name_is_free(&a.name, "")?;
        a.id = config::new_agent_id();
        let cfg = self.update(|c| c.agents.push(a.clone()))?;
        let stored = cfg.agent_by_id(&a.id).cloned().unwrap_or_default();
        Ok((cfg, stored))
    }

    pub fn update_agent(
        &self,
        id: &str,
        f: impl FnOnce(&mut Agent),
    ) -> CrateResult<(Config, Agent)> {
        let current = match self.config().agent_by_id(id) {
            Some(a) => a.clone(),
            None => return Err(NO_SUCH_AGENT.into()),
        };
        let mut next = current;
        f(&mut next);
        next.name = next.name.trim().to_string();
        if next.name.is_empty() {
            return Err("Name the agent: an agent needs a name".into());
        }
        self.name_is_free(&next.name, id)?;
        let next_clone = next.clone();
        let cfg = self.update(|c| {
            for a in &mut c.agents {
                if a.id == id {
                    *a = next_clone.clone();
                }
            }
        })?;
        let stored = cfg.agent_by_id(id).cloned().unwrap_or_default();
        Ok((cfg, stored))
    }

    pub fn remove_agent(&self, id: &str) -> CrateResult<Config> {
        if self.config().agent_by_id(id).is_none() {
            return Err(NO_SUCH_AGENT.into());
        }
        self.update(|c| {
            c.agents.retain(|a| a.id != id);
            for a in &mut c.agents {
                a.calls.retain(|x| x != id);
            }
            if c.agent_id == id {
                c.agent_id = c
                    .agents
                    .iter()
                    .find(|a| a.enabled)
                    .map(|a| a.id.clone())
                    .unwrap_or_default();
            }
        })
    }

    pub fn select_agent(&self, id: &str) -> CrateResult<Config> {
        let a = match self.config().agent_by_id(id) {
            Some(a) => a.clone(),
            None => return Err(NO_SUCH_AGENT.into()),
        };
        if !a.enabled {
            return Err(format!("Agent \"{}\" is disabled: enable it to select it", a.name).into());
        }
        self.update(|c| c.agent_id = id.to_string())
    }

    pub fn agent_keys(&self) -> Vec<String> {
        self.config()
            .agents
            .iter()
            .map(|a| llm::key(&a.url, &a.key, &a.protocol))
            .collect()
    }

    fn name_is_free(&self, name: &str, own: &str) -> CrateResult<()> {
        let cfg = self.config();
        for a in &cfg.agents {
            if a.id != own && a.name.eq_ignore_ascii_case(name) {
                return Err(format!(
                    "An agent named \"{}\" already exists: choose another name",
                    a.name
                )
                .into());
            }
        }
        Ok(())
    }

    // ---------- MCP ----------

    pub fn mcp(&self) -> Vec<MCPServer> {
        self.inner.lock().unwrap().mcp.clone()
    }

    pub fn mcp_server(&self, name: &str) -> Option<MCPServer> {
        self.inner
            .lock()
            .unwrap()
            .mcp
            .iter()
            .find(|s| s.name == name)
            .cloned()
    }

    pub fn set_mcp(&self, servers: Vec<MCPServer>) -> CrateResult<Vec<MCPServer>> {
        let mut seen = Vec::new();
        for s in &servers {
            if seen.contains(&s.name) {
                return Err(
                    format!("Two servers are named {}: give each its own name", s.name).into(),
                );
            }
            seen.push(s.name.clone());
        }
        let file = mcp::file_mcp_from(&servers);
        let (resolved, notes) = mcp::resolve_mcp(file);
        let mut held = self.inner.lock().unwrap();
        held.mcp = resolved.clone();
        held.mcp_notes = notes;
        let snapshot = held.mcp.clone();
        let text = mcp_text(&snapshot);
        drop(held);
        if let Err(e) = persist_mcp(&self.paths, &snapshot) {
            return Err(e);
        }
        self.inner.lock().unwrap().seen_mcp = text;
        Ok(snapshot)
    }

    pub fn mcp_allows(&self, wire: &str) -> bool {
        let prefix = format!("mcp__{}__", "");
        let _ = prefix;
        let held = self.inner.lock().unwrap();
        for srv in &held.mcp {
            let head = format!("mcp__{}__", srv.name);
            if !wire.starts_with(&head) {
                continue;
            }
            for t in &srv.allow {
                if let Some(w) = wire_name(&srv.name, t) {
                    if w == wire {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn allow_mcp(&self, server: &str, tool: &str) -> CrateResult<()> {
        let mut held = self.inner.lock().unwrap();
        let Some(idx) = held.mcp.iter().position(|s| s.name == server) else {
            return Err(format!(
                "No MCP server is named {}: it may have been removed",
                server
            )
            .into());
        };
        if held.mcp[idx].allows(tool) {
            return Ok(());
        }
        let mut list = held.mcp[idx].allow.clone();
        list.push(tool.to_string());
        held.mcp[idx].allow = mcp::normalise_tools(&list);
        let snapshot = held.mcp.clone();
        persist_mcp(&self.paths, &snapshot)?;
        held.seen_mcp = mcp_text(&held.mcp);
        Ok(())
    }
}

fn persist_mcp(p: &Paths, servers: &[MCPServer]) -> CrateResult<()> {
    let text = mcp_text(servers);
    crate::config::write_atomic(&p.mcp, text.as_bytes(), 0o600).map_err(|e| e.into())
}

/// The wire name of one MCP tool: mcp__<server>__<tool>.
pub fn wire_name(server: &str, tool: &str) -> Option<String> {
    if !mcp::valid_server_name(server) || tool.trim().is_empty() || tool.contains("__") {
        return None;
    }
    Some(format!("mcp__{}__{}", server, tool))
}

pub fn normalise_command(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn normalise_prefixes(input: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in input {
        let n = normalise_command(p);
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out.sort_by(|a, b| {
        if a.len() != b.len() {
            b.len().cmp(&a.len())
        } else {
            a.cmp(b)
        }
    });
    out
}

pub fn clean_path(p: &str) -> String {
    let mut out = p.to_string();
    while out.ends_with('/') && out.len() > 1 {
        out.pop();
    }
    out
}

/// Turn a path into the canonical absolute folder used as the path guard root.
pub fn resolve_project(path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err("The path is empty: choose a folder".to_string());
    }
    let abs = std::path::absolute(path).map_err(|e| format!("Resolve {}: {}", path, e))?;
    let real = std::fs::canonicalize(&abs).map_err(|_| {
        format!(
            "Open {}: no such folder, or it cannot be read",
            abs.display()
        )
    })?;
    let info = std::fs::metadata(&real).map_err(|_| {
        format!(
            "Open {}: no such folder, or it cannot be read",
            abs.display()
        )
    })?;
    if !info.is_dir() {
        return Err(format!("{} is a file: choose a folder", abs.display()));
    }
    if std::fs::read_dir(&real).is_err() {
        return Err(format!(
            "Read {}: check the permissions on the folder",
            real.display()
        ));
    }
    let _ = Path::new(&real);
    Ok(real.to_string_lossy().to_string())
}

fn same_set(a: &[String], b: &[String]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut count = BTreeMap::new();
    for p in a {
        *count.entry(p).or_insert(0i64) += 1;
    }
    for p in b {
        let c = count.entry(p).or_insert(0);
        *c -= 1;
        if *c < 0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!(
            "st-store-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let p = crate::config::paths::discover_paths_in(&dir);
        p.ensure_dirs().unwrap();
        p
    }

    #[test]
    fn first_run_writes_defaults() {
        let p = temp_paths("first");
        let s = open(p.clone()).unwrap();
        assert!(p.config.exists());
        assert!(p.allowlist.exists());
        assert_eq!(s.config().listen, "127.0.0.1:7333");
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn allowlist_matches_at_word_boundary_and_keeps_longest() {
        let p = temp_paths("allow");
        let s = open(p.clone()).unwrap();
        s.add_allow("/proj", "git status").unwrap();
        s.add_allow("/proj", "git").unwrap();
        assert_eq!(s.allowlist("/proj")[0], "git status");
        assert_eq!(
            s.allow_match("/proj", "git status -s").unwrap(),
            "git status"
        );
        assert_eq!(s.allow_match("/proj", "git").unwrap(), "git");
        s.add_allow("/proj2", "git status").unwrap();
        assert!(s.allow_match("/proj2", "git statusfoo").is_none());
        assert!(s.add_allow("/proj", "").is_err());
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn agent_lifecycle() {
        let p = temp_paths("agent");
        let s = open(p.clone()).unwrap();
        let mut a = config::default_agent();
        a.name = "Alpha".into();
        a.url = "http://127.0.0.1:8080".into();
        let (cfg, stored) = s.add_agent(a).unwrap();
        assert_eq!(stored.id, cfg.agent_id);
        assert!(s
            .add_agent({
                let mut b = config::default_agent();
                b.name = "alpha".into();
                b
            })
            .is_err());
        let (_, renamed) = s
            .update_agent(&stored.id, |a| a.name = "Alpha2".into())
            .unwrap();
        assert_eq!(renamed.name, "Alpha2");
        s.remove_agent(&stored.id).unwrap();
        assert!(s.config().agent_id.is_empty());
        assert!(s.select_agent(&stored.id).is_err());
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn concurrent_updates_do_not_lose_agents() {
        let p = temp_paths("race");
        let s = std::sync::Arc::new(open(p.clone()).unwrap());
        let mut handles = Vec::new();
        for i in 0..8 {
            let s2 = s.clone();
            handles.push(std::thread::spawn(move || {
                let mut a = config::default_agent();
                a.name = format!("Agent {}", i);
                a.url = "http://127.0.0.1:8080".into();
                s2.add_agent(a).unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(s.config().agents.len(), 8);
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn corrupt_config_stops_startup() {
        let p = temp_paths("corrupt");
        std::fs::write(&p.config, "{not json").unwrap();
        let err = open(p.clone()).err().unwrap();
        assert!(err.to_string().contains("fix the JSON"));
        let _ = std::fs::remove_dir_all(&p.home);
    }

    #[test]
    fn mcp_allow_lists_and_wire_names() {
        let p = temp_paths("mcp");
        let s = open(p.clone()).unwrap();
        let mut srv = MCPServer::default();
        srv.name = "demo".into();
        srv.transport = "stdio".into();
        srv.command = "echo".into();
        srv.enabled = true;
        s.set_mcp(vec![srv]).unwrap();
        assert!(p.mcp.exists());
        s.allow_mcp("demo", "ping").unwrap();
        assert!(s.mcp_allows("mcp__demo__ping"));
        assert!(!s.mcp_allows("mcp__demo__other"));
        assert_eq!(wire_name("demo", "ping").unwrap(), "mcp__demo__ping");
        let _ = std::fs::remove_dir_all(&p.home);
    }
}
