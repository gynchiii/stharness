//! The daemon's HTTP handler: auth, origin check, panic recovery, JSON and SSE.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agent::Engine;
use crate::config::config::{self, Config};
use crate::config::Store;
use crate::http::{ResponseWriter, ServerRequest};
use crate::json::{self, obj, s, Value};
use crate::llm::{self, backend, types::*};
use crate::perms::Broker;
use crate::server::hub::Hub;
use crate::store::{Files, Sessions, Uploads};

pub const COOKIE_NAME: &str = "stharness";

pub struct Probe {
    pub key: String,
    pub at: Instant,
    pub info: Info,
    pub models: Vec<Model>,
    pub info_err: String,
    pub models_err: String,
}

pub struct Server {
    pub cfg: Arc<Store>,
    pub sessions: Arc<Sessions>,
    pub files: Arc<Files>,
    pub uploads: Arc<Uploads>,
    pub engine: Arc<Engine>,
    pub broker: Arc<Broker>,
    pub pool: Arc<llm::Pool>,
    pub hub: Arc<Hub>,
    pub token: String,
    pub listen: String,
    pub version: String,
    pub probe: Arc<Mutex<Option<Probe>>>,
    probing: Arc<AtomicBool>,
    pub started: Instant,
    /// Set by POST /api/shutdown: the daemon process exits cleanly so the next
    /// start runs whatever binary is on disk.
    pub exit: Arc<AtomicBool>,
}

impl Server {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: Arc<Store>,
        sessions: Arc<Sessions>,
        files: Arc<Files>,
        uploads: Arc<Uploads>,
        engine: Arc<Engine>,
        broker: Arc<Broker>,
        pool: Arc<llm::Pool>,
        hub: Arc<Hub>,
        token: &str,
        listen: &str,
        version: &str,
        exit: Arc<AtomicBool>,
    ) -> Arc<Server> {
        Arc::new(Server {
            cfg,
            sessions,
            files,
            uploads,
            engine,
            broker,
            pool,
            hub,
            token: token.to_string(),
            listen: listen.to_string(),
            version: version.to_string(),
            probe: Arc::new(Mutex::new(None)),
            probing: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            exit,
        })
    }

    /// The handler the HTTP server runs per request.
    pub fn handler(self: &Arc<Self>) -> crate::http::Handler {
        let me = self.clone();
        Arc::new(move |req: &ServerRequest, out: &mut ResponseWriter| {
            let me2 = me.clone();
            let req2 = req.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                me2.handle(&req2, out);
            }));
            if result.is_err() {
                out.json(500, "{\"error\":\"Internal error\"}");
            }
        })
    }

    pub fn handle(&self, req: &ServerRequest, out: &mut ResponseWriter) {
        // Request log to stderr.
        let path = req.path.clone();
        if req.method == "OPTIONS" && path.starts_with("/api/") {
            out.respond(204, Vec::new(), b"");
            return;
        }
        // Origin check: a cross-origin Origin or a foreign Host is refused.
        if let Some(origin) = req.header("origin") {
            if !self.origin_allowed(origin) {
                out.json(
                    403,
                    "{\"error\":\"Cross-site requests are refused: connect through stharness\"}",
                );
                return;
            }
        }
        if let Some(host) = req.header("host") {
            if !self.host_allowed(host) {
                out.json(403, "{\"error\":\"The Host header names another server: connect through stharness\"}");
                return;
            }
        }
        // Token exchange on the root URL.
        if req.path == "/" && req.method == "GET" {
            if let Some(tok) = req.query_param("token") {
                if tok == self.token {
                    out.respond(
                        303,
                        vec![
                            ("Location".into(), "/".into()),
                            (
                                "Set-Cookie".into(),
                                format!(
                                    "{}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000",
                                    COOKIE_NAME, self.token
                                ),
                            ),
                        ],
                        b"",
                    );
                    return;
                }
            }
            if !self.authorised(req) {
                out.json(
                    401,
                    "{\"error\":\"Not authorized: pass the stharness bearer token\"}",
                );
                return;
            }
            out.respond(
                200,
                vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
                b"Stharness daemon is running.\n\nRun \"stharness\" in a terminal to attach, or use the JSON API at /api/state.\n",
            );
            return;
        }
        if req.path.starts_with("/api/") && !self.authorised(req) {
            out.json(
                401,
                "{\"error\":\"Not authorized: pass the stharness bearer token\"}",
            );
            return;
        }
        if req.path == "/api/events" || req.path == "/api/events/sessions" {
            self.get_events(req, out);
            return;
        }
        if !req.path.starts_with("/api/") {
            out.json(404, "{\"error\":\"Not found\"}");
            return;
        }
        if let Err((status, msg)) = self.route(req, out) {
            out.json(status, &json::write_compact(&obj(vec![("error", s(&msg))])));
        }
    }

    pub fn authorised(&self, req: &ServerRequest) -> bool {
        if let Some(auth) = req.header("authorization") {
            if let Some(tok) = auth.strip_prefix("Bearer ") {
                if tok.trim() == self.token {
                    return true;
                }
            }
        }
        if let Some(cookie) = req.header("cookie") {
            for part in cookie.split(';') {
                let (k, v) = part.split_once('=').unwrap_or(("", ""));
                if k.trim() == COOKIE_NAME && v.trim() == self.token {
                    return true;
                }
            }
        }
        false
    }

    fn listen_host(&self) -> String {
        self.listen
            .rsplit_once(':')
            .map(|(h, _)| h.trim_matches(['[', ']']).to_string())
            .unwrap_or_else(|| self.listen.clone())
    }

    pub fn host_allowed(&self, hostport: &str) -> bool {
        let host = match hostport.rsplit_once(':') {
            Some((h, _)) if !h.ends_with(']') => h.to_string(),
            _ => hostport.to_string(),
        };
        let host = host.trim_matches(['[', ']']);
        if host == "localhost" || host == "127.0.0.1" || host == "::1" {
            return true;
        }
        let lh = self.listen_host();
        let lh = lh.trim_matches(['[', ']']);
        host == lh || (lh.is_empty())
    }

    pub fn origin_allowed(&self, origin: &str) -> bool {
        if origin.is_empty() {
            return true;
        }
        let rest = origin.split_once("://").map(|(_, r)| r).unwrap_or(origin);
        self.host_allowed(rest)
    }

    /// Ask the active agent's model server for what it is and what models it
    /// holds, cached 15 s and keyed on address and key.
    pub fn probe_active(&self, cfg: &Config) -> (Info, Vec<Model>, String, String, String) {
        let Some(agent) = cfg.agent() else {
            return (
                Info {
                    mode: MODE_UNKNOWN.into(),
                    ..Default::default()
                },
                Vec::new(),
                String::new(),
                String::new(),
                String::new(),
            );
        };
        let key = llm::key(&agent.url, &agent.key, &agent.protocol);
        let cached = {
            let held = self.probe.lock().unwrap();
            held.as_ref().and_then(|p| {
                if p.key == key {
                    Some((
                        p.at.elapsed(),
                        p.info.clone(),
                        p.models.clone(),
                        p.info_err.clone(),
                        p.models_err.clone(),
                    ))
                } else {
                    None
                }
            })
        };
        if let Some((age, info, models, info_err, models_err)) = cached {
            if age >= Duration::from_secs(15) && !self.probing.swap(true, Ordering::Relaxed) {
                // Refresh in the background from a stale cache: pane state polls
                // never wait on a busy model server just to refresh metadata.
                let pool = self.pool.clone();
                let probe = self.probe.clone();
                let probing = self.probing.clone();
                let agent2 = agent.clone();
                let key2 = key.clone();
                std::thread::spawn(move || {
                    let _ = run_probe(pool, probe, probing, agent2, key2);
                });
            }
            return (info, models, info_err, models_err, String::new());
        }
        if self.probing.swap(true, Ordering::Relaxed) {
            return (
                Info {
                    mode: MODE_UNKNOWN.into(),
                    ..Default::default()
                },
                Vec::new(),
                String::new(),
                String::new(),
                String::new(),
            );
        }
        let (info, models, info_err, models_err) = run_probe(
            self.pool.clone(),
            self.probe.clone(),
            self.probing.clone(),
            agent.clone(),
            key,
        );
        (info, models, info_err, models_err, String::new())
    }

    // ---------- wire shapes ----------

    pub fn config_json(cfg: &Config) -> Value {
        obj(vec![
            ("agent", s(&cfg.agent_id)),
            ("permissions", s(&cfg.mode)),
            ("toolset", s(&cfg.toolset)),
            (
                "tools",
                Value::Arr(cfg.tools.iter().map(|t| s(t)).collect()),
            ),
            ("compact_at", Value::Float(cfg.compact_at)),
            ("shell", s(&cfg.shell)),
            (
                "command_timeout_s",
                Value::Int(cfg.command_timeout.as_secs() as i64),
            ),
            (
                "background_after_s",
                Value::Int(cfg.background_after.as_secs() as i64),
            ),
            ("output_limit_bytes", Value::Int(cfg.output_limit_bytes)),
            ("max_tool_calls", Value::Int(cfg.max_tool_calls)),
            ("subagent_wait", Value::Bool(cfg.subagent_wait)),
            ("listen", s(&cfg.listen)),
        ])
    }

    pub fn agent_json(a: &config::Agent) -> Value {
        obj(vec![
            ("id", s(&a.id)),
            ("name", s(&a.name)),
            ("enabled", Value::Bool(a.enabled)),
            ("calls", Value::Arr(a.calls.iter().map(|c| s(c)).collect())),
            ("url", s(&a.url)),
            ("key", s(&a.key)),
            ("protocol", s(&a.protocol)),
            ("model", s(&a.model)),
            ("effort", s(&a.effort)),
            ("preserve_reasoning", Value::Bool(a.preserve_reasoning)),
            ("temperature", opt_f(a.temperature)),
            ("top_p", opt_f(a.top_p)),
            ("top_k", opt_i(a.top_k)),
            ("repeat_penalty", opt_f(a.repeat_penalty)),
            ("max_tokens", opt_i(a.max_tokens)),
            ("max_context", opt_i(a.max_context)),
            ("seed", opt_i(a.seed)),
            ("concurrency", Value::Int(a.concurrency)),
            ("description", s(&a.description)),
            ("instructions", s(&a.instructions)),
        ])
    }

    pub fn search_json(cfg: &Config) -> Value {
        obj(vec![
            ("provider", s(&cfg.search.provider)),
            ("paused", Value::Bool(cfg.search.paused)),
            ("max_hits", Value::Int(cfg.search.max_hits)),
            ("max_chars", Value::Int(cfg.search.max_chars)),
            ("timeout_s", Value::Int(cfg.search.timeout.as_secs() as i64)),
            ("fetch_bridge", s(&cfg.search.fetch_bridge)),
            ("fetch_bridge_key", s(&cfg.search.fetch_bridge_key)),
            (
                "providers",
                Value::Arr(
                    cfg.search
                        .accounts
                        .iter()
                        .map(|a| {
                            obj(vec![
                                ("name", s(&a.name)),
                                ("url", s(&a.url)),
                                ("key", s(&a.key)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }

    pub fn protocols_json() -> Value {
        Value::Arr(
            llm::protocols()
                .iter()
                .map(|p| {
                    obj(vec![
                        ("name", s(&p.name)),
                        ("label", s(&p.label)),
                        ("hint", s(&p.hint)),
                        (
                            "sampling",
                            Value::Arr(p.sampling.iter().map(|x| s(x)).collect()),
                        ),
                        ("default", Value::Bool(p.default)),
                    ])
                })
                .collect(),
        )
    }

    pub fn model_json(m: &Model) -> Value {
        let mut f = vec![
            ("id", s(&m.id)),
            ("status", s(&m.status)),
            ("ctx_hint", Value::Int(m.ctx_hint)),
            ("ctx_source", s(&m.ctx_source)),
            (
                "modalities",
                Value::Arr(m.modalities.iter().map(|x| s(x)).collect()),
            ),
            ("failed", Value::Bool(m.failed)),
        ];
        if let Some(e) = &m.efforts {
            f.push(("efforts", Value::Arr(e.iter().map(|x| s(x)).collect())));
        }
        obj(f)
    }
}

fn run_probe(
    pool: Arc<llm::Pool>,
    probe: Arc<Mutex<Option<Probe>>>,
    probing: Arc<AtomicBool>,
    agent: config::Agent,
    key: String,
) -> (Info, Vec<Model>, String, String) {
    let client = pool.get(&agent.url, &agent.key, &agent.protocol);
    let back = backend::make(client);
    let cancel = new_cancel();
    let (info, info_err) = match back.detect(&cancel) {
        Ok(i) => (i, String::new()),
        Err(e) => (
            Info {
                mode: MODE_UNKNOWN.into(),
                ..Default::default()
            },
            e.message,
        ),
    };
    let (models, models_err) = match back.models(&cancel) {
        Ok(m) => (m, String::new()),
        Err(e) => (Vec::new(), e.message),
    };
    {
        let mut held = probe.lock().unwrap();
        *held = Some(Probe {
            key,
            at: Instant::now(),
            info: info.clone(),
            models: models.clone(),
            info_err: info_err.clone(),
            models_err: models_err.clone(),
        });
    }
    probing.store(false, Ordering::Relaxed);
    (info, models, info_err, models_err)
}

fn opt_i(v: Option<i64>) -> Value {
    match v {
        Some(n) => Value::Int(n),
        None => Value::Null,
    }
}

fn opt_f(v: Option<f64>) -> Value {
    match v {
        Some(n) => Value::Float(n),
        None => Value::Null,
    }
}

fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        other => other,
    }
}

#[allow(dead_code)]
fn unused_os() -> &'static str {
    os_name()
}
