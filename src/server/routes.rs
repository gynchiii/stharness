//! Every /api/* route, translated into calls on the engine, store, config and
//! permission broker.

use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::base64;
use crate::config::config;
use crate::http::{ResponseWriter, ServerRequest};
use crate::json::{self, obj, s, str_list, Value};
use crate::perms::{self, Decision};
use crate::store;

use super::hub::Emitted;
use super::server::Server;

impl Server {
    /// Warms the active agent's probe at startup so the first state read does
    /// not wait on the model server. With no agent selected there is nothing
    /// to read.
    pub fn detect(&self) {
        let cfg = self.cfg.config();
        if cfg.agent().is_some() {
            let _ = self.probe_active(&cfg);
        }
    }

    /// Dispatch one /api/* route. Err carries the status and the reader message.
    pub fn route(
        &self,
        req: &ServerRequest,
        out: &mut ResponseWriter,
    ) -> Result<(), (u16, String)> {
        let path = req.path.trim_end_matches('/');
        let segs: Vec<&str> = path.split('/').filter(|x| !x.is_empty()).collect();
        let method = req.method.as_str();
        let body =
            || -> Value { json::parse(&String::from_utf8_lossy(&req.body)).unwrap_or(Value::Null) };
        match (method, segs.as_slice()) {
            ("GET", ["api", "state"]) => {
                out.json(200, &json::write_compact(&self.state_value()));
                Ok(())
            }
            ("GET", ["api", "models"]) => {
                let cfg = self.cfg.config();
                let (_, models, _, models_err, _) = self.probe_active(&cfg);
                let list = Value::Arr(models.iter().map(Server::model_json).collect());
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("models", list), ("error", s(&models_err))])),
                );
                Ok(())
            }
            ("GET", ["api", "models", "props"]) => {
                out.json(200, "{\"props\":{}}");
                Ok(())
            }
            ("GET", ["api", "tools"]) => {
                let names: Vec<Value> = crate::tools::schemas::ALL_TOOLS
                    .iter()
                    .map(|t| s(*t))
                    .collect();
                out.json(
                    200,
                    &json::write_compact(&obj(vec![
                        ("tools", Value::Arr(names)),
                        (
                            "presets",
                            Value::Arr(vec![s("full"), s("minimal"), s("readonly"), s("custom")]),
                        ),
                    ])),
                );
                Ok(())
            }
            ("POST", ["api", "fs", "paste"]) => {
                let path = paste_upload(&self.uploads, &req.body)?;
                out.json(200, &json::write_compact(&obj(vec![("path", s(&path))])));
                Ok(())
            }
            ("POST", ["api", "projects"]) => {
                let b = body();
                let path = b.str_or("path", "");
                let cfg = self.cfg.add_project(&path).map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("already in the project list") {
                        (409, msg)
                    } else {
                        (400, msg)
                    }
                })?;
                let projects = Value::Arr(cfg.projects.iter().map(|p| s(p)).collect());
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("projects", projects)])),
                );
                Ok(())
            }
            ("PUT", ["api", "projects"]) => {
                let b = body();
                let paths = str_list(&b, "projects");
                let paths = if paths.is_empty() {
                    str_list(&b, "paths")
                } else {
                    paths
                };
                let cfg = self
                    .cfg
                    .reorder_projects(&paths)
                    .map_err(|e| (400, e.to_string()))?;
                let projects = Value::Arr(cfg.projects.iter().map(|p| s(p)).collect());
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("projects", projects)])),
                );
                Ok(())
            }
            ("DELETE", ["api", "projects"]) => {
                let b = body();
                let path = b.str_or("path", "");
                let cfg = self
                    .cfg
                    .remove_project(&path)
                    .map_err(|e| (400, e.to_string()))?;
                let projects = Value::Arr(cfg.projects.iter().map(|p| s(p)).collect());
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("projects", projects)])),
                );
                Ok(())
            }
            ("GET", ["api", "projects", "files"]) => {
                let project = req.query_param("project").unwrap_or_default();
                if !self.cfg.has_project(&project) {
                    return Err((404, "No project at that path: add it first".into()));
                }
                let q = req.query_param("q").unwrap_or_default();
                let files = crate::tools::find::find_files(&project, &q, 30)
                    .map_err(|e| (500, format!("List the project files: {}", e)))?;
                out.json(
                    200,
                    &json::write_compact(&obj(vec![(
                        "files",
                        Value::Arr(files.iter().map(|f| s(f)).collect()),
                    )])),
                );
                Ok(())
            }
            ("GET", ["api", "allowlist"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let list = self.cfg.allowlist(&project);
                out.json(
                    200,
                    &json::write_compact(&obj(vec![
                        ("project", s(&project)),
                        ("prefixes", Value::Arr(list.iter().map(|p| s(p)).collect())),
                    ])),
                );
                Ok(())
            }
            ("DELETE", ["api", "allowlist"]) => {
                let b = body();
                let project = b.str_or("project", "").or_query(req, "project");
                let prefix = b.str_or("prefix", "").or_query(req, "prefix");
                self.cfg
                    .remove_allow(&project, &prefix)
                    .map_err(|e| (400, e.to_string()))?;
                let list = self.cfg.allowlist(&project);
                out.json(
                    200,
                    &json::write_compact(&obj(vec![
                        ("project", s(&project)),
                        ("prefixes", Value::Arr(list.iter().map(|p| s(p)).collect())),
                    ])),
                );
                Ok(())
            }
            ("POST", ["api", "shutdown"]) => {
                out.json(200, "{\"stopping\":true}");
                let exit = self.exit.clone();
                // Let the reply reach the caller before the daemon loop exits.
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(80));
                    exit.store(true, Ordering::Relaxed);
                });
                Ok(())
            }
            ("GET", ["api", "sessions"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let list = self.engine.list(&project);
                let items: Vec<Value> = list
                    .iter()
                    .map(|sm| {
                        let mut v = sm.to_json();
                        if let Value::Obj(ref mut f) = v {
                            let busy = self.engine.busy_map().contains_key(&sm.id);
                            f.push(("busy".to_string(), Value::Bool(busy)));
                        }
                        v
                    })
                    .collect();
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("sessions", Value::Arr(items))])),
                );
                Ok(())
            }
            ("POST", ["api", "sessions"]) => {
                let b = body();
                let project = b.str_or("project", "").or_query(req, "project");
                let project = if project.is_empty() {
                    self.cfg
                        .config()
                        .projects
                        .first()
                        .cloned()
                        .unwrap_or_default()
                } else {
                    project
                };
                let agent = b.str_or("agent", "").or_query(req, "agent");
                let sess = self
                    .engine
                    .create_with_agent(&project, &agent)
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, &json::write_compact(&self.session_view(&sess.id)));
                Ok(())
            }
            ("GET", ["api", "sessions", id]) => {
                let since = req
                    .query_param("since_seq")
                    .and_then(|v| v.parse::<i64>().ok());
                out.json(
                    200,
                    &json::write_compact(&self.session_view_since(id, since)),
                );
                Ok(())
            }
            ("PUT", ["api", "sessions", id]) => {
                let b = body();
                let title = b.str_or("title", "");
                self.engine
                    .rename(id, &title)
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, &json::write_compact(&self.session_view(id)));
                Ok(())
            }
            ("DELETE", ["api", "sessions", id]) => {
                if !self.sessions.has(id) {
                    return Err((
                        404,
                        "No session with that id: it may have been deleted".into(),
                    ));
                }
                match self.engine.delete(id) {
                    Ok(()) => {
                        out.respond(204, Vec::new(), b"");
                        Ok(())
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        if msg.contains("busy") {
                            Err((409, msg))
                        } else {
                            Err((404, msg))
                        }
                    }
                }
            }
            ("POST", ["api", "sessions", id, "message"]) => {
                let b = body();
                let text = b.str_or("text", "");
                let files = str_list(&b, "files");
                if text.trim().is_empty() && files.is_empty() {
                    return Err((400, "The message is empty".into()));
                }
                let sent = self
                    .engine
                    .send(id, &text, &files)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(
                    200,
                    &json::write_compact(&obj(vec![
                        ("seq", Value::Int(sent.seq)),
                        ("busy", Value::Bool(sent.busy)),
                    ])),
                );
                Ok(())
            }
            ("POST", ["api", "sessions", id, "stop"]) => {
                let status = self.engine.stop(id).map_err(|e| (409, e.to_string()))?;
                out.json(200, &json::write_compact(&obj(vec![("state", s(&status))])));
                Ok(())
            }
            ("DELETE", ["api", "sessions", id, "steers", steer]) => {
                self.engine
                    .delete_steer(id, steer)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("POST", ["api", "sessions", id, "steers", steer, "move"]) => {
                let b = body();
                let dir = b.opt_int("dir").unwrap_or(0);
                self.engine
                    .move_steer(id, steer, dir)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("POST", ["api", "sessions", id, "steers", steer, "now"]) => {
                self.engine
                    .steer_now(id, steer)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("POST", ["api", "sessions", id, "compact"]) => {
                self.engine.compact(id).map_err(|e| (409, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("POST", ["api", "sessions", id, "undo"]) => {
                let n = self.engine.undo(id).map_err(|e| (404, e.to_string()))?;
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("undone", Value::Int(n))])),
                );
                Ok(())
            }
            ("POST", ["api", "sessions", id, "resend"]) => {
                let b = body();
                let seq = b.opt_int("seq").unwrap_or(0);
                let text = b.opt_str("text");
                self.engine
                    .resend(id, seq, text)
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("PUT", ["api", "sessions", id, "mode"]) => {
                let b = body();
                let mode = b.str_or("mode", "");
                if !config::valid_work_mode(&mode) {
                    return Err((400, "mode is plan or execute".into()));
                }
                let live = self.engine.live_for(id).map_err(|e| (404, e.to_string()))?;
                live.session.lock().unwrap().mode = mode;
                let snapshot = live.session.lock().unwrap().clone();
                self.sessions
                    .save(&snapshot)
                    .map_err(|e| (500, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("PUT", ["api", "sessions", id, "effort"]) => {
                let b = body();
                let effort = b.str_or("effort", "");
                if !effort.is_empty() && !crate::llm::valid_effort(&effort) {
                    return Err((400, format!("effort is {}", crate::llm::EFFORT_NAMES)));
                }
                let live = self.engine.live_for(id).map_err(|e| (404, e.to_string()))?;
                live.session.lock().unwrap().effort = effort;
                let snapshot = live.session.lock().unwrap().clone();
                self.sessions
                    .save(&snapshot)
                    .map_err(|e| (500, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("PUT", ["api", "sessions", id, "agent"]) => {
                let b = body();
                let agent_id = b.str_or("agent", "");
                if agent_id.is_empty() {
                    return Err((400, "agent is required".into()));
                }
                self.engine.set_agent(id, &agent_id).map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("No session") {
                        (404, msg)
                    } else if msg.contains("busy") || msg.contains("Stop the turn") {
                        (409, msg)
                    } else {
                        (400, msg)
                    }
                })?;
                out.json(200, &json::write_compact(&self.session_view(id)));
                Ok(())
            }
            ("PUT", ["api", "sessions", id, "permissions"]) => {
                let b = body();
                let fallback = b.str_or("mode", "");
                let m = b.str_or("permissions", &fallback);
                let live = self.engine.live_for(id).map_err(|e| (404, e.to_string()))?;
                if !m.is_empty() {
                    if !config::valid_mode(&m) {
                        return Err((400, "permissions is ask, allowlist or full".into()));
                    }
                    live.session.lock().unwrap().permissions = m.clone();
                    let snapshot = live.session.lock().unwrap().clone();
                    self.sessions
                        .save(&snapshot)
                        .map_err(|e| (500, e.to_string()))?;
                }
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("POST", ["api", "permissions", id]) => {
                let b = body();
                let d = perms::decision_from_json(&b);
                if d.kind.is_empty() {
                    return Err((400, "decision is once, always or deny".into()));
                }
                self.broker
                    .resolve(id, d)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("POST", ["api", "questions", id]) => {
                let b = body();
                let text = b
                    .opt_str("text")
                    .or_else(|| b.opt_str("answer"))
                    .unwrap_or_default();
                let session = b.str_or("session", "");
                self.engine
                    .answer_question(&session, id, &text)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(200, "{\"ok\":true}");
                Ok(())
            }
            ("GET", ["api", "agents"]) => {
                let cfg = self.cfg.config();
                let list: Vec<Value> = cfg.agents.iter().map(Server::agent_json).collect();
                out.json(
                    200,
                    &json::write_compact(&obj(vec![("agents", Value::Arr(list))])),
                );
                Ok(())
            }
            ("POST", ["api", "agents"]) => {
                let b = body();
                let mut a = config::default_agent();
                apply_agent_fields(&mut a, &b);
                let (cfg, stored) = self.cfg.add_agent(a).map_err(|e| (400, e.to_string()))?;
                let _ = cfg;
                out.json(200, &json::write_compact(&Server::agent_json(&stored)));
                Ok(())
            }
            ("POST", ["api", "agents", "probe"]) => {
                let b = body();
                let mut a = config::default_agent();
                apply_agent_fields(&mut a, &b);
                out.json(200, &json::write_compact(&self.probe_agent_value(&a)));
                Ok(())
            }
            ("PUT", ["api", "agents", id]) => {
                let b = body();
                let (_, stored) = self
                    .cfg
                    .update_agent(id, |a| apply_agent_fields(a, &b))
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, &json::write_compact(&Server::agent_json(&stored)));
                Ok(())
            }
            ("DELETE", ["api", "agents", id]) => {
                let cfg = self
                    .cfg
                    .remove_agent(id)
                    .map_err(|e| (404, e.to_string()))?;
                out.json(200, &json::write_compact(&Server::config_json(&cfg)));
                Ok(())
            }
            ("POST", ["api", "agents", id, "select"]) => {
                let cfg = self
                    .cfg
                    .select_agent(id)
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, &json::write_compact(&Server::config_json(&cfg)));
                Ok(())
            }
            ("PUT", ["api", "config"]) => {
                let b = body();
                let cfg = self
                    .cfg
                    .update(|c| apply_config_fields(c, &b))
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, &json::write_compact(&Server::config_json(&cfg)));
                Ok(())
            }
            ("GET", ["api", "memory"]) => match self.cfg.memory() {
                Err(e) if e.to_string().contains("not a regular file") => Err((500, e.to_string())),
                Err(e) => {
                    out.json(
                        200,
                        &json::write_compact(&obj(vec![
                            ("notes", Value::Arr(Vec::new())),
                            ("problem", s(&e.to_string())),
                        ])),
                    );
                    Ok(())
                }
                Ok(notes) => {
                    out.json(
                        200,
                        &json::write_compact(&obj(vec![(
                            "notes",
                            Value::Arr(notes.iter().map(|n| s(n)).collect()),
                        )])),
                    );
                    Ok(())
                }
            },
            ("PUT", ["api", "memory"]) => {
                let b = body();
                let notes = if b.get("notes").is_some() {
                    str_list(&b, "notes")
                } else {
                    str_list(&b, "memory")
                };
                let base = str_list(&b, "base");
                let replace = b.opt_bool("replace").unwrap_or(false);
                let saved = if replace {
                    self.cfg.replace_memory(&notes)
                } else {
                    self.cfg.set_memory(&base, &notes)
                }
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("changed") || msg.contains("not a regular file") {
                        (409, msg)
                    } else {
                        (400, msg)
                    }
                })?;
                out.json(
                    200,
                    &json::write_compact(&obj(vec![(
                        "notes",
                        Value::Arr(saved.iter().map(|n| s(n)).collect()),
                    )])),
                );
                Ok(())
            }
            ("PUT", ["api", "search"]) => {
                let b = body();
                let cfg = self
                    .cfg
                    .update(|c| apply_search_fields(&mut c.search, &b))
                    .map_err(|e| (400, e.to_string()))?;
                out.json(200, &json::write_compact(&Server::search_json(&cfg)));
                Ok(())
            }
            ("POST", ["api", "search", "probe"]) => {
                let b = body();
                let name = b.str_or("provider", "");
                let url = b.str_or("url", "");
                let key = b.str_or("key", "");
                let cancel = crate::llm::new_cancel();
                let result = match crate::search::build(&name, &url, &key, Duration::from_secs(20))
                {
                    Some(p) => match p.check(&cancel) {
                        Ok(()) => "{\"ok\":true}".to_string(),
                        Err(e) => json::write_compact(&obj(vec![("error", s(&e.to_string()))])),
                    },
                    None => json::write_compact(&obj(vec![("error", s("No provider named"))])),
                };
                out.json(200, &result);
                Ok(())
            }
            ("GET", ["api", "git"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let repo = match self.resolve_repo(out, &project) {
                    Ok(Some(r)) => r,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(e),
                };
                match repo.status() {
                    Ok(st) => {
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![
                                ("available", Value::Bool(true)),
                                ("repo", Value::Bool(true)),
                                ("status", st.to_json()),
                            ])),
                        );
                        Ok(())
                    }
                    Err(e) => Err(git_error("Read the status", &e)),
                }
            }
            ("GET", ["api", "git", "log"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let repo = match self.resolve_repo(out, &project) {
                    Ok(Some(r)) => r,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(e),
                };
                match repo.log(60) {
                    Ok(commits) => {
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![(
                                "commits",
                                Value::Arr(commits.iter().map(|c| c.to_json()).collect()),
                            )])),
                        );
                        Ok(())
                    }
                    Err(e) => Err(git_error("Read the history", &e)),
                }
            }
            ("GET", ["api", "git", "show"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let repo = match self.resolve_repo(out, &project) {
                    Ok(Some(r)) => r,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(e),
                };
                let hash = req.query_param("hash").unwrap_or_default();
                if hash.is_empty() || hash.starts_with('-') {
                    return Err((400, "Name a commit by its hash".into()));
                }
                match repo.show(&hash) {
                    Ok(files) => {
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![(
                                "files",
                                Value::Arr(files.iter().map(|f| f.to_json()).collect()),
                            )])),
                        );
                        Ok(())
                    }
                    Err(e) => Err(git_error("Read the commit", &e)),
                }
            }
            ("GET", ["api", "git", "branches"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let repo = match self.resolve_repo(out, &project) {
                    Ok(Some(r)) => r,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(e),
                };
                match repo.branches() {
                    Ok((local, remote)) => {
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![
                                (
                                    "local",
                                    Value::Arr(local.iter().map(|b| b.to_json()).collect()),
                                ),
                                ("remote", Value::Arr(remote.iter().map(|r| s(r)).collect())),
                            ])),
                        );
                        Ok(())
                    }
                    Err(e) => Err(git_error("List the branches", &e)),
                }
            }
            ("GET", ["api", "git", "patch"]) => {
                let project = req.query_param("project").unwrap_or_default();
                let repo = match self.resolve_repo(out, &project) {
                    Ok(Some(r)) => r,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(e),
                };
                match repo.patch(false) {
                    Ok(patch) => {
                        out.json(200, &json::write_compact(&obj(vec![("patch", s(&patch))])));
                        Ok(())
                    }
                    Err(e) => Err(git_error("Build the diff", &e)),
                }
            }
            ("POST", ["api", "git", "init"]) => {
                let b = body();
                let project = b.str_or("project", "");
                if !self.cfg.has_project(&project) {
                    return Err((404, "No project at that path: add it first".into()));
                }
                match crate::git::Repo::init(&project) {
                    Ok(()) => {
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![("ok", Value::Bool(true))])),
                        );
                        Ok(())
                    }
                    Err(e) => Err(git_error("Initialize the repository", &e)),
                }
            }
            ("POST", ["api", "git", op]) => {
                let b = body();
                let project = b.str_or("project", "");
                let op = *op;
                let repo = match self.resolve_repo(out, &project) {
                    Ok(Some(r)) => r,
                    Ok(None) => return Ok(()),
                    Err(e) => return Err(e),
                };
                let paths = str_list(&b, "paths");
                let mut reply_fields: Vec<(&str, Value)> = vec![("ok", Value::Bool(true))];
                let result: Result<(), (u16, String)> = match op {
                    "stage" => repo.stage(&paths).map_err(|e| git_error("Stage", &e)),
                    "unstage" => repo.unstage(&paths).map_err(|e| git_error("Unstage", &e)),
                    "discard" => repo.discard(&paths).map_err(|e| git_error("Discard", &e)),
                    "hunk" => match b.get("hunk") {
                        Some(h) if !matches!(h, Value::Null) => {
                            let href = crate::git::ops::HunkRef::from_json(h);
                            let action = b.str_or("action", "");
                            match repo.apply_hunk(&href, &action) {
                                Ok(()) => Ok(()),
                                Err(e) if e == crate::git::ops::ERR_HUNK_MOVED => Err((
                                    409,
                                    "That hunk has changed since it was shown: look again and retry"
                                        .into(),
                                )),
                                Err(e) => Err(git_error("Change the hunk", &e)),
                            }
                        }
                        _ => Err((400, "Name the hunk to change".into())),
                    },
                    "commit" => {
                        let req = crate::git::ops::CommitRequest {
                            message: b.str_or("message", ""),
                            amend: b.opt_bool("amend").unwrap_or(false),
                            all: b.opt_bool("all").unwrap_or(false),
                        };
                        match repo.commit_req(&req) {
                            Ok(hash) => {
                                reply_fields.push(("hash", s(&hash)));
                                if b.opt_bool("push").unwrap_or(false) {
                                    if let Err(pe) = repo.push() {
                                        let msg = crate::git::error_message(&pe);
                                        reply_fields.push((
                                            "push_error",
                                            s(&format!(
                                                "Committed {}, but the push failed: {}",
                                                hash, msg
                                            )),
                                        ));
                                    }
                                }
                                Ok(())
                            }
                            Err(e) => Err(git_error("Commit", &e)),
                        }
                    }
                    "undo" => repo.undo().map_err(|e| git_error("Undo the commit", &e)),
                    "fetch" => repo.fetch().map_err(|e| git_error("Fetch", &e)),
                    "pull" => repo.pull().map_err(|e| git_error("Pull", &e)),
                    "push" => repo.push().map_err(|e| git_error("Push", &e)),
                    "stash" => repo
                        .stash(&b.str_or("message", ""))
                        .map_err(|e| git_error("Stash", &e)),
                    "checkout" => {
                        let req = crate::git::ops::CheckoutRequest {
                            branch: b.str_or("branch", ""),
                            create: b.opt_bool("create").unwrap_or(false),
                            start: b.str_or("start", ""),
                            stash: b.opt_bool("stash").unwrap_or(false),
                        };
                        repo.checkout(&req)
                            .map_err(|e| git_error("Switch branch", &e))
                    }
                    other => Err((404, format!("No git action named {:?}", other))),
                };
                result?;
                out.json(200, &json::write_compact(&obj(reply_fields)));
                Ok(())
            }
            ("GET", ["api", "mcp"]) => {
                out.json(200, &json::write_compact(&self.mcp_servers_json()));
                Ok(())
            }
            ("PUT", ["api", "mcp"]) => {
                let b = body();
                let items = b.get("servers").and_then(|v| v.as_arr()).unwrap_or(&[]);
                let mut records = Vec::new();
                for item in items {
                    let srv = mcp_record(item).map_err(|e| (400, e))?;
                    records.push(srv);
                }
                let saved = self
                    .cfg
                    .set_mcp(records)
                    .map_err(|e| (400, e.to_string()))?;
                if let Some(m) = self.engine.mcp() {
                    m.configure(&saved);
                }
                out.json(200, &json::write_compact(&self.mcp_servers_json()));
                Ok(())
            }
            ("POST", ["api", "mcp", "probe"]) => {
                let b = body();
                let srv = mcp_record(&b).map_err(|e| (400, e))?;
                let file = crate::config::mcp::file_mcp_from(&[srv]);
                let (resolved, _) = crate::config::mcp::resolve_mcp(file);
                let srv = resolved.into_iter().next().unwrap_or_default();
                if !srv.problem.is_empty() {
                    out.json(
                        200,
                        &json::write_compact(&obj(vec![
                            ("ok", Value::Bool(false)),
                            ("error", s(&srv.problem)),
                        ])),
                    );
                    return Ok(());
                }
                let Some(m) = self.engine.mcp() else {
                    out.json(
                        200,
                        &json::write_compact(&obj(vec![
                            ("ok", Value::Bool(false)),
                            ("error", s("MCP is not running in this harness")),
                        ])),
                    );
                    return Ok(());
                };
                let mut project = String::new();
                if crate::mcp::server::per_project(&srv) {
                    if let Some(first) = self.cfg.config().projects.first() {
                        project = first.clone();
                    }
                }
                match m.probe(&srv, &project, Duration::from_secs(60)) {
                    Err(e) => {
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![
                                ("ok", Value::Bool(false)),
                                (
                                    "error",
                                    s(&format!("The server did not start: {}", e.message)),
                                ),
                            ])),
                        );
                    }
                    Ok((info, tools, notes)) => {
                        let list: Vec<Value> = tools
                            .iter()
                            .map(|t| {
                                obj(vec![
                                    ("name", s(&t.name)),
                                    ("description", s(&t.description)),
                                ])
                            })
                            .collect();
                        out.json(
                            200,
                            &json::write_compact(&obj(vec![
                                ("ok", Value::Bool(true)),
                                (
                                    "server",
                                    obj(vec![
                                        ("name", s(&info.name)),
                                        ("version", s(&info.version)),
                                        ("protocol", s(&info.protocol)),
                                    ]),
                                ),
                                ("tools", Value::Arr(list)),
                                ("notes", Value::Arr(notes.iter().map(|n| s(n)).collect())),
                            ])),
                        );
                    }
                }
                Ok(())
            }
            ("GET", ["api", "routines"]) => {
                out.json(200, "{\"routines\":[]}");
                Ok(())
            }
            _ => Err((404, "Not found".into())),
        }
    }

    fn mcp_servers_json(&self) -> Value {
        let statuses = self.engine.mcp().map(|m| m.status()).unwrap_or_default();
        let servers = self.cfg.mcp();
        let mut list: Vec<Value> = Vec::new();
        for srv in servers {
            let st = statuses.iter().find(|x| x.name == srv.name);
            let mut state = "idle".to_string();
            let mut error = String::new();
            let mut tools: Vec<Value> = Vec::new();
            let mut running = 0i64;
            let mut descriptions: Vec<(String, Value)> = Vec::new();
            if let Some(st) = st {
                state = st.state.as_str().to_string();
                tools = st.tools.iter().map(|t| s(t)).collect();
                running = st.running as i64;
                let mut names: Vec<&String> = st.descriptions.keys().collect();
                names.sort();
                for n in names {
                    descriptions.push((n.clone(), s(&st.descriptions[n])));
                }
                if !st.error.is_empty() {
                    error = format!("The last start failed: {}", st.error);
                }
            }
            list.push(obj(vec![
                ("name", s(&srv.name)),
                ("enabled", Value::Bool(srv.enabled)),
                ("transport", s(&srv.transport)),
                ("command", s(&srv.command)),
                ("args", Value::Arr(srv.args.iter().map(|a| s(a)).collect())),
                (
                    "env",
                    Value::Obj(srv.env.iter().map(|(k, v)| (k.clone(), s(v))).collect()),
                ),
                ("cwd", s(&srv.cwd)),
                ("url", s(&srv.url)),
                (
                    "headers",
                    Value::Obj(srv.headers.iter().map(|(k, v)| (k.clone(), s(v))).collect()),
                ),
                ("timeout_s", Value::Int(srv.timeout.as_secs() as i64)),
                ("read_only", Value::Bool(srv.read_only)),
                (
                    "allow",
                    Value::Arr(srv.allow.iter().map(|a| s(a)).collect()),
                ),
                (
                    "disabled_tools",
                    Value::Arr(srv.disabled.iter().map(|a| s(a)).collect()),
                ),
                ("problem", s(&srv.problem)),
                ("state", s(&state)),
                ("error", s(&error)),
                ("tools", Value::Arr(tools)),
                ("running", Value::Int(running)),
                ("descriptions", Value::Obj(descriptions)),
            ]));
        }
        obj(vec![("servers", Value::Arr(list))])
    }

    /// Resolves the project a git request names. A missing binary and a
    /// folder outside any repository are states the panel draws: they answer
    /// 200 with a flag and write the reply here.
    fn resolve_repo(
        &self,
        out: &mut ResponseWriter,
        project: &str,
    ) -> Result<Option<crate::git::Repo>, (u16, String)> {
        if !self.cfg.has_project(project) {
            return Err((404, "No project at that path: add it first".into()));
        }
        match crate::git::Repo::open(project) {
            Ok(r) => Ok(Some(r)),
            Err(e) if crate::git::is_missing(&e) => {
                out.json(
                    200,
                    &json::write_compact(&obj(vec![
                        ("available", Value::Bool(false)),
                        ("repo", Value::Bool(false)),
                    ])),
                );
                Ok(None)
            }
            Err(e) if crate::git::is_not_repo(&e) => {
                out.json(
                    200,
                    &json::write_compact(&obj(vec![
                        ("available", Value::Bool(true)),
                        ("repo", Value::Bool(false)),
                    ])),
                );
                Ok(None)
            }
            Err(e) => Err(git_error("Read the repository", &e)),
        }
    }

    fn state_value(&self) -> Value {
        let cfg = self.cfg.config();
        let (info, models, info_err, models_err, _) = self.probe_active(&cfg);
        let mode = if info.mode.is_empty() || !info_err.is_empty() {
            crate::llm::MODE_UNKNOWN.to_string()
        } else {
            info.mode.clone()
        };
        let mut notes = self.cfg.notes();
        if notes.is_empty() {
            notes = Vec::new();
        }
        let projects = cfg.projects.clone();
        obj(vec![
            ("mode", s(&mode)),
            ("build", s(&info.model)),
            (
                "agents",
                Value::Arr(cfg.agents.iter().map(Server::agent_json).collect()),
            ),
            ("agent", s(&cfg.agent_id)),
            ("autoload", Value::Bool(false)),
            ("detect_error", s(&info_err)),
            ("detect_kind", s(&String::new())),
            ("config", Server::config_json(&cfg)),
            (
                "config_notes",
                Value::Arr(notes.iter().map(|n| s(n)).collect()),
            ),
            ("search", Server::search_json(&cfg)),
            (
                "projects",
                Value::Arr(projects.iter().map(|p| s(p)).collect()),
            ),
            (
                "models",
                Value::Arr(models.iter().map(Server::model_json).collect()),
            ),
            ("models_error", s(&models_err)),
            ("models_kind", s(&String::new())),
            ("protocols", Server::protocols_json()),
            (
                "os",
                s(if std::env::consts::OS == "macos" {
                    "darwin"
                } else {
                    std::env::consts::OS
                }),
            ),
            ("version", s(&self.version)),
        ])
    }

    fn probe_agent_value(&self, a: &config::Agent) -> Value {
        let client = self.pool.get(&a.url, &a.key, &a.protocol);
        let back = crate::llm::backend::make(client);
        let cancel = crate::llm::new_cancel();
        let (info, info_err) = match back.detect(&cancel) {
            Ok(i) => (i, String::new()),
            Err(e) => (
                crate::llm::types::Info {
                    mode: crate::llm::MODE_UNKNOWN.into(),
                    ..Default::default()
                },
                e.message,
            ),
        };
        let (models, models_err) = match back.models(&cancel) {
            Ok(m) => (m, String::new()),
            Err(e) => (Vec::new(), e.message),
        };
        obj(vec![
            ("mode", s(&info.mode)),
            ("build", s(&info.model)),
            ("detect_error", s(&info_err)),
            (
                "models",
                Value::Arr(models.iter().map(Server::model_json).collect()),
            ),
            ("models_error", s(&models_err)),
        ])
    }

    pub fn session_view(&self, id: &str) -> Value {
        self.session_view_since(id, None)
    }

    pub fn session_view_since(&self, id: &str, since: Option<i64>) -> Value {
        if let Ok(live) = self.engine.live_for(id) {
            let sess = live.session.lock().unwrap();
            return self.session_view_for(&sess, Some(&live), since);
        }
        let sess = store::Session::default();
        self.session_view_for(&sess, None, since)
    }

    fn session_view_for(
        &self,
        sess: &store::Session,
        live: Option<&std::sync::Arc<crate::agent::Live>>,
        since: Option<i64>,
    ) -> Value {
        let cfg = self.cfg.config();
        let agent = crate::agent::engine::session_agent(&cfg, sess).unwrap_or_default();
        let permissions = if sess.permissions.is_empty() {
            cfg.mode.clone()
        } else {
            sess.permissions.clone()
        };
        let (nctx, source) = agent.window(sess.n_ctx, &sess.n_ctx_source);
        let fill = live
            .map(|l| l.state.lock().unwrap().fill)
            .unwrap_or_else(|| crate::agent::engine::compute_fill(sess));
        let state = live.map(|l| l.status()).unwrap_or_else(|| "idle".into());
        let steers: Vec<Value> = live
            .map(|l| {
                let held = l.state.lock().unwrap().steers.clone();
                match crate::agent::session::steers_json(&held) {
                    Value::Arr(a) => a,
                    _ => Vec::new(),
                }
            })
            .unwrap_or_default();
        let pending: Vec<Value> = self
            .broker
            .pending(&sess.id)
            .iter()
            .map(|r| r.to_json())
            .collect();
        let question = self.engine.pending_questions(&sess.id);
        let mut fields: Vec<(&str, Value)> = vec![
            ("id", s(&sess.id)),
            ("project", s(&sess.project)),
            ("title", s(&sess.title)),
            ("agent", s(&sess.agent)),
            ("model", s(&sess.model)),
            ("parent", s(&sess.parent)),
            ("updated", s(&sess.updated)),
            (
                "mode",
                s(if sess.mode.is_empty() {
                    "execute"
                } else {
                    &sess.mode
                }),
            ),
            ("permissions", s(&permissions)),
            ("effort", s(&sess.effort)),
            ("routine_mode", s(&sess.routine_mode)),
            (
                "toolset",
                s(if sess.toolset.is_empty() {
                    "full"
                } else {
                    &sess.toolset
                }),
            ),
            (
                "tools",
                Value::Arr(sess.tools.iter().map(|t| s(t)).collect()),
            ),
            (
                "plan",
                sess.plan
                    .as_ref()
                    .map(|p| p.to_json())
                    .unwrap_or(Value::Null),
            ),
            (
                "draft",
                sess.draft
                    .as_ref()
                    .map(|p| p.to_json())
                    .unwrap_or(Value::Null),
            ),
            (
                "children",
                Value::Arr(
                    self.engine
                        .children(&sess.id)
                        .iter()
                        .map(|c| c.to_json())
                        .collect(),
                ),
            ),
            ("steers", Value::Arr(steers)),
            (
                "procs",
                live.map(|l| crate::agent::procs::list_json(&l.procs.lock().unwrap()))
                    .unwrap_or_else(|| Value::Arr(Vec::new())),
            ),
            ("state", s(&state)),
            ("n_ctx", Value::Int(nctx)),
            ("n_ctx_source", s(&source)),
            ("fill", Value::Int(fill)),
            ("compactions", Value::Int(sess.compactions)),
            (
                "compactable",
                Value::Bool(!live.map(|l| l.busy()).unwrap_or(false)),
            ),
            ("pending", Value::Arr(pending)),
            (
                "entries",
                Value::Arr(
                    sess.entries
                        .iter()
                        .filter(|e| since.map(|n| e.seq > n).unwrap_or(true))
                        .map(|e| {
                            let mut v = e.to_json();
                            if let Value::Obj(ref mut f) = v {
                                f.retain(|(k, _)| k != "replay");
                            }
                            v
                        })
                        .collect(),
                ),
            ),
            (
                "todos",
                Value::Arr(
                    sess.todos
                        .iter()
                        .map(|t| obj(vec![("content", s(&t.content)), ("status", s(&t.status))]))
                        .collect(),
                ),
            ),
            ("last_seq", Value::Int(self.hub.mark(&sess.id))),
        ];
        if let Some(q) = question.first() {
            fields.push((
                "question",
                obj(vec![
                    ("id", s(&q.id)),
                    ("question", s(&q.question)),
                    (
                        "options",
                        Value::Arr(q.options.iter().map(|o| s(o)).collect()),
                    ),
                ]),
            ));
        }
        if since.is_some() {
            fields.push(("partial", Value::Bool(true)));
        }
        obj(fields)
    }

    /// SSE stream for one session (or all sessions when session is empty) with
    /// replay after Last-Event-ID or from.
    pub fn get_events(&self, req: &ServerRequest, out: &mut ResponseWriter) {
        let session = req
            .query_param("session")
            .unwrap_or_else(|| "*".to_string());
        let from = req
            .query_param("from")
            .and_then(|v| v.parse::<i64>().ok())
            .or_else(|| {
                req.header("last-event-id")
                    .and_then(|v| v.trim().parse::<i64>().ok())
            });
        out.start_stream(
            200,
            vec![
                ("Content-Type".into(), "text/event-stream".into()),
                ("Cache-Control".into(), "no-cache".into()),
            ],
        );
        let (id, replay, rx) = self.hub.subscribe(&session, from);
        for ev in replay {
            write_sse(out, &ev);
        }
        loop {
            match rx.recv_timeout(Duration::from_secs(15)) {
                Ok(ev) => write_sse(out, &ev),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if self.hub.is_closed() {
                        break;
                    }
                    out.write_chunk(b": keepalive\n\n");
                }
                Err(_) => break,
            }
        }
        self.hub.unsubscribe(&session, id);
        let _ = Ordering::Relaxed;
    }
}

fn mcp_clean_map(b: &Value, key: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(fields) = b.get(key).and_then(|v| v.as_obj()) {
        for (k, v) in fields {
            let k = k.trim();
            if k.is_empty() {
                continue;
            }
            if let Some(text) = v.str() {
                out.insert(k.to_string(), text.to_string());
            }
        }
    }
    out
}

fn mcp_record(b: &Value) -> Result<crate::config::mcp::MCPServer, String> {
    let raw_name = b.str_or("name", "");
    let name = raw_name.trim().to_string();
    if !crate::config::mcp::valid_server_name(&name) {
        return Err(format!(
            "Server name {:?} may hold only letters, digits, - and _, up to 32",
            raw_name
        ));
    }
    let timeout_s = b.opt_int("timeout_s").unwrap_or(0);
    if !(0..=crate::config::mcp::MAX_MCP_TIMEOUT_S).contains(&timeout_s) {
        return Err(format!(
            "The timeout for {} is outside 1 to {} seconds",
            name,
            crate::config::mcp::MAX_MCP_TIMEOUT_S
        ));
    }
    Ok(crate::config::mcp::MCPServer {
        name,
        enabled: b.opt_bool("enabled").unwrap_or(true),
        transport: b.str_or("transport", "").trim().to_string(),
        command: b.str_or("command", "").trim().to_string(),
        args: str_list(b, "args"),
        env: mcp_clean_map(b, "env"),
        cwd: b.str_or("cwd", "").trim().to_string(),
        url: b.str_or("url", "").trim().to_string(),
        headers: mcp_clean_map(b, "headers"),
        timeout: Duration::from_secs(timeout_s as u64),
        read_only: b.opt_bool("read_only").unwrap_or(false),
        allow: str_list(b, "allow"),
        disabled: str_list(b, "disabled_tools"),
        problem: String::new(),
    })
}

fn git_error(what: &str, err: &str) -> (u16, String) {
    let msg = crate::git::error_message(err);
    let status = if crate::git::is_missing(err) {
        503
    } else {
        409
    };
    (status, format!("{} failed: {}", what, msg))
}

fn write_sse(out: &mut ResponseWriter, ev: &Emitted) {
    let text = format!("id: {}\ndata: {}\n\n", ev.seq, ev.json);
    out.write_chunk(text.as_bytes());
}

trait OrQuery {
    fn or_query(self, req: &ServerRequest, name: &str) -> String;
}

impl OrQuery for String {
    fn or_query(self, req: &ServerRequest, name: &str) -> String {
        if self.is_empty() {
            req.query_param(name).unwrap_or_default()
        } else {
            self
        }
    }
}

fn apply_agent_fields(a: &mut config::Agent, b: &Value) {
    if let Some(v) = b.opt_str("name") {
        a.name = v;
    }
    if let Some(v) = b.opt_bool("enabled") {
        a.enabled = v;
    }
    if b.get("calls").is_some() {
        a.calls = str_list(b, "calls");
    }
    if let Some(v) = b.opt_str("url") {
        if let Some(valid) = config::valid_address(&v) {
            a.url = valid;
        } else if v.trim().is_empty() {
            a.url.clear();
        }
    }
    if let Some(v) = b.opt_str("key") {
        a.key = v;
    }
    if let Some(v) = b.opt_str("protocol") {
        if crate::llm::valid_protocol(&v) {
            a.protocol = v;
        }
    }
    if let Some(v) = b.opt_str("model") {
        a.model = v;
    }
    if let Some(v) = b.opt_str("effort") {
        if crate::llm::valid_effort(&v) {
            a.effort = v;
        }
    }
    if let Some(v) = b.opt_bool("preserve_reasoning") {
        a.preserve_reasoning = v;
    }
    if b.get("temperature").is_some() {
        a.temperature = b.opt_float("temperature");
    }
    if b.get("top_p").is_some() {
        a.top_p = b.opt_float("top_p");
    }
    if b.get("top_k").is_some() {
        a.top_k = b.opt_int("top_k");
    }
    if b.get("repeat_penalty").is_some() {
        a.repeat_penalty = b.opt_float("repeat_penalty");
    }
    if b.get("max_tokens").is_some() {
        a.max_tokens = b.opt_int("max_tokens");
    }
    if b.get("max_context").is_some() {
        a.max_context = b.opt_int("max_context");
    }
    if b.get("seed").is_some() {
        a.seed = b.opt_int("seed");
    }
    if let Some(v) = b.opt_int("concurrency") {
        a.concurrency = v.clamp(1, config::MAX_CONCURRENCY);
    }
    if let Some(v) = b.opt_str("description") {
        a.description = v;
    }
    if let Some(v) = b.opt_str("instructions") {
        a.instructions = v.trim().to_string();
    }
}

fn apply_config_fields(c: &mut config::Config, b: &Value) {
    if let Some(v) = b.opt_str("agent") {
        c.agent_id = v;
    }
    if let Some(v) = b.opt_str("permissions") {
        if config::valid_mode(&v) {
            c.mode = v;
        }
    }
    if let Some(v) = b.opt_str("toolset") {
        if config::valid_toolset(&v) {
            c.toolset = v;
        }
    }
    if b.get("tools").is_some() {
        c.tools = str_list(b, "tools");
    }
    if let Some(v) = b.opt_float("compact_at") {
        c.compact_at = v.clamp(0.05, 0.95);
    }
    if let Some(v) = b.opt_str("shell") {
        if v.starts_with('/') {
            c.shell = v;
        }
    }
    if let Some(v) = b.opt_int("command_timeout_s") {
        c.command_timeout = Duration::from_secs(v.clamp(1, 3600) as u64);
    }
    if let Some(v) = b.opt_int("background_after_s") {
        c.background_after = Duration::from_secs(v.clamp(0, 3600) as u64);
    }
    if let Some(v) = b.opt_int("output_limit_bytes") {
        c.output_limit_bytes = v.clamp(1024, 4_194_304);
    }
    if let Some(v) = b.opt_int("max_tool_calls") {
        c.max_tool_calls = v.clamp(0, 1000);
    }
    if let Some(v) = b.opt_bool("subagent_wait") {
        c.subagent_wait = v;
    }
}

fn apply_search_fields(search: &mut config::Search, b: &Value) {
    if let Some(v) = b.opt_str("provider") {
        if v.is_empty() || crate::search::valid_name(&v) {
            search.provider = v;
        }
    }
    if let Some(v) = b.opt_bool("paused") {
        search.paused = v;
    }
    if let Some(v) = b.opt_int("max_hits") {
        search.max_hits = v.clamp(1, config::MAX_SEARCH_MAX_HITS);
    }
    if let Some(v) = b.opt_int("max_chars") {
        search.max_chars = v.clamp(config::MIN_SEARCH_MAX_CHARS, config::MAX_SEARCH_MAX_CHARS);
    }
    if let Some(v) = b.opt_int("timeout_s") {
        search.timeout = Duration::from_secs(v.clamp(1, config::MAX_SEARCH_TIMEOUT_S) as u64);
    }
    if let Some(v) = b.opt_str("fetch_bridge") {
        search.fetch_bridge = v;
    }
    if let Some(v) = b.opt_str("fetch_bridge_key") {
        search.fetch_bridge_key = v;
    }
    if let Some(items) = b.get("providers").and_then(|p| p.as_arr()) {
        for item in items {
            let name = item.str_or("name", "");
            if let Some(existing) = search.accounts.iter_mut().find(|a| a.name == name) {
                if let Some(u) = item.opt_str("url") {
                    existing.url = u;
                }
                if let Some(k) = item.opt_str("key") {
                    existing.key = k;
                }
            }
        }
    }
}

/// Stores bytes the browser has no path for, which is an image or a block of
/// text pasted into the composer. What comes back is a path, so the message
/// that carries it attaches a file like any other.
pub fn paste_upload(uploads: &crate::store::Uploads, raw: &[u8]) -> Result<String, (u16, String)> {
    let budget = 2 * crate::tools::image::MAX_IMAGE as usize;
    if raw.len() > budget {
        return Err((
            400,
            "The pasted file did not arrive whole: paste a smaller one".into(),
        ));
    }
    let Ok(body) = json::parse(&String::from_utf8_lossy(raw)) else {
        return Err((
            400,
            "The pasted file did not arrive whole: paste a smaller one".into(),
        ));
    };
    let name = body.str_or("name", "");
    let encoded = body.str_or("data", "");
    let Some(data) = base64::decode(&encoded) else {
        return Err((400, "The pasted file is not encoded as base64".into()));
    };
    if data.is_empty() {
        return Err((400, "The pasted file is empty".into()));
    }
    // Text is inlined into the prompt and held to a smaller limit than an
    // image, so what a paste is decides the size it may be.
    let head = &data[..data.len().min(512)];
    let limit = if crate::tools::image::detect_image(head).is_some() {
        crate::tools::image::MAX_IMAGE
    } else {
        crate::tools::MAX_ATTACHMENT
    };
    if data.len() as u64 > limit {
        return Err((
            413,
            format!(
                "The pasted file is {} kb, the limit is {} kb",
                data.len() / 1024,
                limit as usize / 1024
            ),
        ));
    }
    let name = if name.trim().is_empty() {
        "Pasted file".to_string()
    } else {
        name
    };
    uploads.prune();
    uploads.save(&name, &data).map_err(|e| (500, e.to_string()))
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    fn body(name: &str, data: &[u8]) -> Vec<u8> {
        json::write_compact(&obj(vec![
            ("name", s(name)),
            ("data", s(&base64::encode(data))),
        ]))
        .into_bytes()
    }

    #[test]
    fn paste_stores_file_and_rejects_bad_input() {
        let root = std::env::temp_dir().join(format!("st-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let uploads = crate::store::open_uploads(&root).unwrap();
        let path = paste_upload(&uploads, &body("Pasted text.txt", b"pasted words\n")).unwrap();
        assert_eq!(
            std::path::Path::new(&path)
                .file_name()
                .unwrap()
                .to_string_lossy(),
            "Pasted text.txt"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"pasted words\n");

        let escaped = paste_upload(&uploads, &body("../../escape.txt", b"x")).unwrap();
        let ep = std::path::Path::new(&escaped);
        assert_eq!(ep.file_name().unwrap().to_string_lossy(), "escape.txt");
        assert_eq!(
            ep.parent().unwrap().parent().unwrap(),
            root.as_path(),
            "escaped the uploads directory"
        );

        let big = vec![b'a'; (crate::tools::MAX_ATTACHMENT as usize) + 1];
        let err = paste_upload(&uploads, &body("Huge.txt", &big)).unwrap_err();
        assert_eq!(err.0, 413);
        assert!(err.1.contains("the limit is 256 kb"), "body = {}", err.1);

        let empty = paste_upload(&uploads, &body("Empty.txt", b"")).unwrap_err();
        assert_eq!(empty.0, 400);
        assert_eq!(empty.1, "The pasted file is empty");
        let bad = json::write_compact(&obj(vec![
            ("name", s("Bad.png")),
            ("data", s("not base64!")),
        ]))
        .into_bytes();
        let err = paste_upload(&uploads, &bad).unwrap_err();
        assert_eq!(err.0, 400);
        assert_eq!(err.1, "The pasted file is not encoded as base64");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[allow(dead_code)]
fn session_missing() -> store::Session {
    store::Session::default()
}
