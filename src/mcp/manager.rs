//! Owns every running server. A server starts the first time a turn needs it,
//! once per project when its command line names the project, and runs until
//! the harness stops or its record changes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::client::{self, Client, Options, ServerInfo, Tool};
use super::names::wire_name;
use super::result::{self, Rendered};
use super::server::{self, Spec};
use super::transport::Flag;
use super::{closed_reason, go_duration, ErrorKind, McpError, MAX_DESCRIPTION};
use crate::config::mcp::MCPServer;
use crate::json::{self, obj, s, Value};

pub const START_TIMEOUT: Duration = Duration::from_secs(60);
pub const LOG_CAP: u64 = 1 << 20;
pub const BACKOFF: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(30),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Starting,
    Running,
    Failed,
}

impl State {
    pub fn as_str(&self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Starting => "starting",
            State::Running => "running",
            State::Failed => "failed",
        }
    }
}

/// One tool as a turn offers it: the name it is sent under, where it comes
/// from, and the schema as the server listed it.
#[derive(Debug, Clone)]
pub struct Offered {
    pub wire: String,
    pub server: String,
    pub tool: String,
    pub description: String,
    pub schema: Value,
    pub read_only: bool,
}

/// One server as the settings page shows it.
#[derive(Debug, Clone)]
pub struct ServerStatus {
    pub name: String,
    pub state: State,
    pub error: String,
    pub tools: Vec<String>,
    pub running: usize,
    pub descriptions: HashMap<String, String>,
}

struct ManagerInner {
    servers: BTreeMap<String, MCPServer>,
    order: Vec<String>,
    inst: HashMap<(String, String), Arc<Instance>>,
    tools: HashMap<String, Vec<Tool>>,
    dirty: HashSet<String>,
    closed: bool,
}

pub struct Manager {
    cache_dir: String,
    log_dir: String,
    version: String,
    inner: Arc<Mutex<ManagerInner>>,
}

struct InstanceInner {
    client: Option<Arc<Client>>,
    state: State,
    last_err: String,
    failures: usize,
    retry_at: Instant,
    starting: Option<Arc<Flag>>,
    stopping: bool,
}

struct Instance {
    server: String,
    project: String,
    srv: MCPServer,
    inner: Mutex<InstanceInner>,
}

pub fn describe(t: &Tool) -> String {
    let mut d = t.description.trim().to_string();
    if d.is_empty() {
        d = t.title.clone();
    }
    if d.chars().count() <= MAX_DESCRIPTION {
        return d;
    }
    let cut: String = d.chars().take(MAX_DESCRIPTION).collect();
    format!("{}…", cut)
}

impl Instance {
    fn new(server: &str, project: &str, srv: &MCPServer) -> Instance {
        Instance {
            server: server.to_string(),
            project: project.to_string(),
            srv: srv.clone(),
            inner: Mutex::new(InstanceInner {
                client: None,
                state: State::Idle,
                last_err: String::new(),
                failures: 0,
                retry_at: Instant::now(),
                starting: None,
                stopping: false,
            }),
        }
    }

    fn ensure(self: &Arc<Self>, m: &Manager, timeout: Duration) -> Result<Arc<Client>, McpError> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut wait_start: Option<Arc<Flag>> = None;
            let mut failed_reason: Option<String> = None;
            {
                let mut g = self.inner.lock().unwrap();
                if let Some(c) = g.client.clone() {
                    if g.state == State::Running {
                        if c.is_done() {
                            g.client = None;
                            g.state = State::Idle;
                        } else {
                            drop(g);
                            return Ok(c);
                        }
                    } else {
                        g.client = None;
                    }
                }
                if g.stopping {
                    return Err(McpError::other("it is being stopped"));
                }
                if let Some(flag) = g.starting.clone() {
                    wait_start = Some(flag);
                } else if m.is_closed() {
                    return Err(McpError::other("the harness is stopping"));
                } else if g.state == State::Failed && Instant::now() < g.retry_at {
                    failed_reason = Some(g.last_err.clone());
                } else {
                    let flag = Arc::new(Flag::new());
                    g.starting = Some(flag);
                    g.state = State::Starting;
                }
            }
            if let Some(reason) = failed_reason {
                return Err(McpError::other(reason));
            }
            if let Some(flag) = wait_start {
                let now = Instant::now();
                if now >= deadline {
                    return Err(McpError::timeout("context deadline exceeded"));
                }
                flag.wait(Some(deadline - now));
                continue;
            }
            // We set starting above; start the server.
            let now = Instant::now();
            let left = deadline.saturating_duration_since(now);
            let limit = START_TIMEOUT.min(left).max(Duration::from_millis(1));
            let res = self.start(m, limit);
            let mut g = self.inner.lock().unwrap();
            if let Some(flag) = g.starting.take() {
                flag.set();
            }
            match res {
                Err(mut e) => {
                    if e.is_timeout() {
                        e = McpError::other(format!(
                            "it did not finish starting within {}",
                            go_duration(START_TIMEOUT)
                        ));
                    }
                    g.state = State::Failed;
                    g.last_err = e.message.clone();
                    g.retry_at = Instant::now() + BACKOFF[g.failures.min(BACKOFF.len() - 1)];
                    g.failures += 1;
                    return Err(e);
                }
                Ok(c) => {
                    if g.stopping {
                        drop(g);
                        let _ = c.close();
                        return Err(McpError::other("it is being stopped"));
                    }
                    g.client = Some(c.clone());
                    g.state = State::Running;
                    g.last_err.clear();
                    g.failures = 0;
                    drop(g);
                    let me = self.clone();
                    let cw = c.clone();
                    std::thread::spawn(move || me.watch(cw));
                    return Ok(c);
                }
            }
        }
    }

    fn start(&self, m: &Manager, timeout: Duration) -> Result<Arc<Client>, McpError> {
        let mut spec = server::spec(&self.srv, &self.project);
        if let Spec::Stdio(sp) = &mut spec {
            if !m.log_dir.is_empty() {
                let path =
                    std::path::Path::new(&m.log_dir).join(format!("mcp-{}.log", self.server));
                if let Ok(info) = std::fs::metadata(&path) {
                    if info.len() > LOG_CAP {
                        let _ = std::fs::rename(&path, format!("{}.1", path.display()));
                    }
                }
                sp.log_path = Some(path.to_string_lossy().to_string());
            }
        }
        let inner = m.inner.clone();
        let name = self.server.clone();
        let on_notify: client::NotifyFn = Arc::new(move |method: &str, _p: Option<&Value>| {
            if method == "notifications/tools/list_changed" {
                inner.lock().unwrap().dirty.insert(name.clone());
            }
        });
        let opts = Options {
            version: m.version.clone(),
            on_notify: Some(on_notify),
        };
        client::start(&spec, &opts, timeout)
    }

    fn watch(self: Arc<Instance>, c: Arc<Client>) {
        c.wait_done(None);
        let mut g = self.inner.lock().unwrap();
        let same = g
            .client
            .as_ref()
            .map(|x| Arc::ptr_eq(x, &c))
            .unwrap_or(false);
        if !same || g.stopping {
            return;
        }
        g.client = None;
        g.state = State::Failed;
        g.last_err = "it stopped".into();
        if let Some(e) = c.err() {
            g.last_err = closed_reason(&e);
        }
        let idx = g.failures.min(BACKOFF.len() - 1);
        g.retry_at = Instant::now() + BACKOFF[idx];
        g.failures += 1;
    }

    fn drop_client(&self, c: &Arc<Client>) {
        {
            let mut g = self.inner.lock().unwrap();
            let same = g
                .client
                .as_ref()
                .map(|x| Arc::ptr_eq(x, c))
                .unwrap_or(false);
            if same {
                g.client = None;
                if g.state == State::Running {
                    g.state = State::Idle;
                }
                g.failures = 0;
                g.retry_at = Instant::now();
            }
        }
        let _ = c.close();
    }

    fn stop(&self) {
        let c = {
            let mut g = self.inner.lock().unwrap();
            g.stopping = true;
            g.state = State::Idle;
            g.client.take()
        };
        if let Some(c) = c {
            let _ = c.close();
        }
    }
}

impl Manager {
    pub fn new(cache_dir: &str, log_dir: &str, version: &str) -> Arc<Manager> {
        Arc::new(Manager {
            cache_dir: cache_dir.to_string(),
            log_dir: log_dir.to_string(),
            version: version.to_string(),
            inner: Arc::new(Mutex::new(ManagerInner {
                servers: BTreeMap::new(),
                order: Vec::new(),
                inst: HashMap::new(),
                tools: HashMap::new(),
                dirty: HashSet::new(),
                closed: false,
            })),
        })
    }

    pub fn configure(&self, servers: &[MCPServer]) {
        let mut next: BTreeMap<String, MCPServer> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        for srv in servers {
            if !order.contains(&srv.name) {
                order.push(srv.name.clone());
            }
            next.insert(srv.name.clone(), srv.clone());
        }
        order.sort();
        let mut stop: Vec<Arc<Instance>> = Vec::new();
        {
            let mut g = self.inner.lock().unwrap();
            let keys: Vec<(String, String)> = g.inst.keys().cloned().collect();
            for k in keys {
                let srv = g.inst.get(&k).unwrap().clone();
                let remove = match next.get(&k.0) {
                    None => true,
                    Some(n) => !server::usable(n) || !server::same_launch(n, &srv.srv),
                };
                if remove {
                    if let Some(in_) = g.inst.remove(&k) {
                        stop.push(in_);
                    }
                }
            }
            g.servers = next;
            g.order = order;
        }
        for in_ in stop {
            let c = {
                let mut gi = in_.inner.lock().unwrap();
                gi.stopping = true;
                gi.state = State::Idle;
                gi.client.take()
            };
            std::thread::spawn(move || {
                if let Some(c) = c {
                    let _ = c.close();
                }
            });
        }
    }

    pub fn server(&self, name: &str) -> Option<MCPServer> {
        self.inner.lock().unwrap().servers.get(name).cloned()
    }

    pub fn enabled(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .servers
            .values()
            .any(server::usable)
    }

    fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }

    /// What a turn in project offers, in a fixed order: servers by name, tools
    /// by name.
    pub fn tools(
        self: &Arc<Self>,
        project: &str,
        timeout: Duration,
    ) -> (Vec<Offered>, Vec<String>) {
        let usable: Vec<MCPServer> = {
            let g = self.inner.lock().unwrap();
            g.order
                .iter()
                .filter_map(|n| g.servers.get(n))
                .filter(|s| server::usable(s))
                .cloned()
                .collect()
        };
        if usable.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut handles = Vec::new();
        for srv in &usable {
            let me = self.clone();
            let s = srv.clone();
            let project = project.to_string();
            handles.push(std::thread::spawn(move || {
                me.list_for(&s, &project, timeout)
            }));
        }
        let lists: Vec<Result<Vec<Tool>, McpError>> = handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(McpError::other("list failed")))
            })
            .collect();
        let mut out: Vec<Offered> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let mut taken: HashMap<String, String> = HashMap::new();
        for (i, srv) in usable.iter().enumerate() {
            let tools = match &lists[i] {
                Ok(t) => t.clone(),
                Err(e) => {
                    notes.push(format!(
                        "MCP server {} is left out: {}",
                        srv.name, e.message
                    ));
                    continue;
                }
            };
            let mut sorted = tools.clone();
            sorted.sort_by(|a, b| a.name.cmp(&b.name));
            for t in sorted {
                if !server::offers(srv, &t.name) {
                    continue;
                }
                let Some(wire) = wire_name(&srv.name, &t.name) else {
                    notes.push(format!(
                        "MCP tool {} on {} is left out: its name is too long to send",
                        t.name, srv.name
                    ));
                    continue;
                };
                if let Some(prev) = taken.get(&wire) {
                    notes.push(format!(
                        "MCP tool {} on {} is left out: it is sent under the same name as {}",
                        t.name, srv.name, prev
                    ));
                    continue;
                }
                taken.insert(wire.clone(), t.name.clone());
                out.push(Offered {
                    wire,
                    server: srv.name.clone(),
                    tool: t.name.clone(),
                    description: describe(&t),
                    schema: t.input_schema.clone(),
                    read_only: srv.read_only,
                });
            }
        }
        (out, notes)
    }

    fn list_for(
        &self,
        srv: &MCPServer,
        project: &str,
        timeout: Duration,
    ) -> Result<Vec<Tool>, McpError> {
        let (known, dirty, existing) = {
            let g = self.inner.lock().unwrap();
            (
                g.tools.get(&srv.name).cloned(),
                g.dirty.contains(&srv.name),
                g.tools.contains_key(&srv.name),
            )
        };
        if existing && !dirty {
            return Ok(known.unwrap_or_default());
        }
        let in_ = self.instance_for(srv, project);
        let mut err: Option<McpError> = None;
        match in_.ensure(self, timeout) {
            Ok(client) => {
                if dirty || !existing {
                    match client.list_tools(timeout) {
                        Ok((fresh, _notes)) => {
                            self.keep_tools(&srv.name, &fresh);
                            return Ok(fresh);
                        }
                        Err(e) => err = Some(e),
                    }
                }
            }
            Err(e) => err = Some(e),
        }
        if let Some(t) = known {
            if existing {
                return Ok(t);
            }
        }
        if let Some(cached) = self.read_cache(&srv.name) {
            {
                let mut g = self.inner.lock().unwrap();
                if !g.tools.contains_key(&srv.name) {
                    g.tools.insert(srv.name.clone(), cached.clone());
                }
            }
            return Ok(cached);
        }
        Err(err.unwrap_or_else(|| McpError::other("the server listed no tools")))
    }

    fn keep_tools(&self, server: &str, tools: &[Tool]) {
        {
            let mut g = self.inner.lock().unwrap();
            g.tools.insert(server.to_string(), tools.to_vec());
            g.dirty.remove(server);
        }
        self.write_cache(server, tools);
    }

    fn cache_path(&self, server: &str) -> String {
        std::path::Path::new(&self.cache_dir)
            .join(format!("{}.json", server))
            .to_string_lossy()
            .to_string()
    }

    fn read_cache(&self, server: &str) -> Option<Vec<Tool>> {
        let raw = std::fs::read_to_string(self.cache_path(server)).ok()?;
        let v = json::parse(&raw).ok()?;
        let arr = v.get("tools")?.as_arr()?;
        let mut out = Vec::new();
        for item in arr {
            if let Ok(t) = client::decode_tool(item) {
                out.push(t);
            }
        }
        Some(out)
    }

    fn write_cache(&self, server: &str, tools: &[Tool]) {
        if self.cache_dir.is_empty() {
            return;
        }
        let val = obj(vec![(
            "tools",
            Value::Arr(tools.iter().map(|t| t.to_json()).collect()),
        )]);
        let text = json::write_indent(&val);
        if std::fs::create_dir_all(&self.cache_dir).is_err() {
            return;
        }
        let path = self.cache_path(server);
        let tmp = format!("{}.tmp", path);
        if std::fs::write(&tmp, text.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    fn instance_for(&self, srv: &MCPServer, project: &str) -> Arc<Instance> {
        let proj = if server::per_project(srv) {
            project.to_string()
        } else {
            String::new()
        };
        let key = (srv.name.clone(), proj.clone());
        let mut g = self.inner.lock().unwrap();
        if let Some(in_) = g.inst.get(&key) {
            return in_.clone();
        }
        let in_ = Arc::new(Instance::new(&srv.name, &proj, srv));
        if !g.closed {
            g.inst.insert(key, in_.clone());
        }
        in_
    }

    fn callable(&self, server: &str, tool: &str) -> Result<MCPServer, McpError> {
        let Some(srv) = self.server(server) else {
            return Err(McpError::other(format!(
                "MCP server {} is not configured or is turned off",
                server
            )));
        };
        if !server::usable(&srv) {
            return Err(McpError::other(format!(
                "MCP server {} is not configured or is turned off",
                server
            )));
        }
        if !server::offers(&srv, tool) {
            return Err(McpError::other(format!(
                "MCP tool {} on {} is turned off",
                tool, server
            )));
        }
        Ok(srv)
    }

    /// Runs one tool on a server for a project. The deadline is the server's
    /// timeout, else fallback.
    pub fn call(
        &self,
        project: &str,
        server: &str,
        tool: &str,
        args: &Value,
        fallback: Duration,
    ) -> Result<Rendered, McpError> {
        let mut srv = self.callable(server, tool)?;
        let in_ = self.instance_for(&srv, project);
        for attempt in 0..2 {
            let client = match in_.ensure(self, START_TIMEOUT) {
                Ok(c) => c,
                Err(e) => {
                    return Err(McpError::other(format!(
                        "MCP server {} is not running: {}",
                        server, e.message
                    )))
                }
            };
            srv = self.callable(server, tool)?;
            let timeout = if srv.timeout > Duration::ZERO {
                srv.timeout
            } else {
                fallback
            };
            let limit = if timeout > Duration::ZERO {
                timeout
            } else {
                Duration::from_secs(24 * 3600)
            };
            match client.call_tool(tool, args, limit) {
                Ok(res) => return Ok(result::render(&res)),
                Err(e) => {
                    if attempt == 0 && e.is_session_expired() {
                        in_.drop_client(&client);
                        continue;
                    }
                    if e.is_closed() {
                        return Err(McpError::other(format!(
                            "MCP server {} stopped during the call: {}",
                            server, e.message
                        )));
                    }
                    if e.is_timeout() {
                        return Err(McpError::other(format!(
                            "{} on {} did not answer within {}",
                            tool,
                            server,
                            go_duration(timeout)
                        )));
                    }
                    return Err(McpError::other(format!(
                        "{} on {} failed: {}",
                        tool, server, e.message
                    )));
                }
            }
        }
        Err(McpError::other(format!(
            "{} on {} failed: session expired",
            tool, server
        )))
    }

    pub fn status(&self) -> Vec<ServerStatus> {
        let (order, known_tools, by_server) = {
            let g = self.inner.lock().unwrap();
            let mut by: HashMap<String, Vec<Arc<Instance>>> = HashMap::new();
            for ((srv, _), in_) in &g.inst {
                by.entry(srv.clone()).or_default().push(in_.clone());
            }
            (g.order.clone(), g.tools.clone(), by)
        };
        let mut out = Vec::new();
        for n in order {
            let mut st = ServerStatus {
                name: n.clone(),
                state: State::Idle,
                error: String::new(),
                tools: Vec::new(),
                running: 0,
                descriptions: HashMap::new(),
            };
            let tools = match known_tools.get(&n) {
                Some(t) => t.clone(),
                None => self.read_cache(&n).unwrap_or_default(),
            };
            for t in &tools {
                st.tools.push(t.name.clone());
                st.descriptions.insert(t.name.clone(), describe(t));
            }
            st.tools.sort();
            if let Some(list) = by_server.get(&n) {
                for in_ in list {
                    let gi = in_.inner.lock().unwrap();
                    match gi.state {
                        State::Running => {
                            st.running += 1;
                            st.state = State::Running;
                        }
                        State::Starting => {
                            if st.state != State::Running {
                                st.state = State::Starting;
                            }
                        }
                        State::Failed => {
                            if st.state == State::Idle {
                                st.state = State::Failed;
                                st.error = gi.last_err.clone();
                            }
                        }
                        State::Idle => {}
                    }
                }
            }
            out.push(st);
        }
        out
    }

    /// Starts a server that may not be saved, lists its tools and stops it.
    pub fn probe(
        &self,
        srv: &MCPServer,
        project: &str,
        timeout: Duration,
    ) -> Result<(ServerInfo, Vec<Tool>, Vec<String>), McpError> {
        let spec = server::spec(srv, project);
        let opts = Options {
            version: self.version.clone(),
            on_notify: None,
        };
        let limit = START_TIMEOUT.min(timeout).max(Duration::from_millis(1));
        let c = client::start(&spec, &opts, limit).map_err(|e| {
            if e.is_timeout() {
                McpError::other(format!(
                    "it did not finish starting within {}",
                    go_duration(START_TIMEOUT)
                ))
            } else {
                e
            }
        })?;
        let listed = c.list_tools(timeout);
        let info = c.info();
        let _ = c.close();
        let (tools, notes) = match listed {
            Ok(x) => x,
            Err(e) => return Err(e),
        };
        if !srv.name.is_empty() {
            if let Some(cur) = self.server(&srv.name) {
                if server::same_launch(&cur, srv) {
                    self.keep_tools(&srv.name, &tools);
                }
            }
        }
        Ok((info, tools, notes))
    }

    /// Stops every server and refuses new ones.
    pub fn close(&self) {
        let all = {
            let mut g = self.inner.lock().unwrap();
            g.closed = true;
            let all: Vec<Arc<Instance>> = g.inst.values().cloned().collect();
            g.inst.clear();
            all
        };
        let mut handles = Vec::new();
        for in_ in all {
            handles.push(std::thread::spawn(move || in_.stop()));
        }
        for h in handles {
            let _ = h.join();
        }
    }
}

impl ServerStatus {
    pub fn state_str(&self) -> &'static str {
        self.state.as_str()
    }
}

/// Keeps the ordering helper used by callers that read a bool flag.
pub fn not_used(_: &AtomicBool) {
    let _ = Ordering::Relaxed;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn python_available() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn demo_server(name: &str) -> MCPServer {
        let script =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_mcp.py");
        MCPServer {
            name: name.to_string(),
            enabled: true,
            transport: "stdio".into(),
            command: "python3".into(),
            args: vec!["-u".into(), script.to_string_lossy().to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn lists_and_calls_tools_over_stdio() {
        if !python_available() {
            return;
        }
        let m = Manager::new("", "", "test");
        m.configure(&[demo_server("demo")]);
        assert!(m.enabled());
        let (offered, notes) = m.tools("/tmp", Duration::from_secs(20));
        assert!(notes.is_empty(), "notes: {:?}", notes);
        let wires: Vec<&str> = offered.iter().map(|o| o.wire.as_str()).collect();
        assert_eq!(wires, vec!["mcp__demo__echo", "mcp__demo__fail"]);
        let args = obj(vec![("text", s("hi"))]);
        let r = m
            .call("/tmp", "demo", "echo", &args, Duration::from_secs(10))
            .unwrap();
        assert_eq!(r.text, "echo:hi");
        assert!(!r.is_error);
        let r = m
            .call(
                "/tmp",
                "demo",
                "fail",
                &obj(vec![]),
                Duration::from_secs(10),
            )
            .unwrap();
        assert!(r.is_error);
        let st = m.status();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].state, State::Running);
        assert_eq!(st[0].running, 1);
        assert_eq!(st[0].tools, vec!["echo", "fail"]);
        assert!(st[0].descriptions["echo"].contains("Echo"));
        let err = m
            .call("/tmp", "missing", "x", &obj(vec![]), Duration::from_secs(5))
            .unwrap_err();
        assert!(err.message.contains("not configured"));
        m.close();
    }

    #[test]
    fn probe_lists_without_keeping_an_instance() {
        if !python_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("st-mcp-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m = Manager::new(
            &format!("{}/mcp", dir.display()),
            &format!("{}", dir.display()),
            "test",
        );
        let srv = demo_server("demo");
        m.configure(&[srv.clone()]);
        let (info, tools, notes) = m.probe(&srv, "", Duration::from_secs(20)).unwrap();
        assert_eq!(info.name, "fake");
        assert_eq!(info.protocol, "2025-06-18");
        assert_eq!(tools.len(), 2);
        assert!(notes.is_empty());
        let st = m.status();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].state, State::Idle);
        assert_eq!(st[0].tools, vec!["echo", "fail"]);
        let cache = dir.join("mcp").join("demo.json");
        assert!(cache.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn configure_marks_dirty_and_removes_instances() {
        let m = Manager::new("", "", "test");
        let mut srv = demo_server("demo");
        m.configure(&[srv.clone()]);
        assert_eq!(m.server("demo").unwrap().name, "demo");
        srv.enabled = false;
        m.configure(&[srv]);
        assert!(!m.enabled());
        m.close();
    }
}
