//! The evaluator: task definition, one task run in an isolated temp project
//! and state dir, criteria grading, JSONL traces and compare.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::agent::Engine;
use crate::config;
use crate::json::{self, obj, s, Value};
use crate::perms::Broker;
use crate::store;

#[derive(Debug, Clone)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub category: String,
    pub files: Vec<(String, String)>,
    pub prompt: String,
    pub criteria: Vec<Criterion>,
}

#[derive(Debug, Clone)]
pub struct Criterion {
    pub name: String,
    /// check is given the project folder; returns (passed, detail).
    pub check: fn(&str) -> (bool, String),
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub url: String,
    pub key: String,
    pub protocol: String,
    pub model: String,
    pub effort: String,
    pub trials: usize,
    pub task_timeout: Duration,
    pub max_tool_calls: i64,
    pub out_path: String,
}

#[derive(Debug, Clone)]
pub struct CriterionResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunResult {
    pub run_id: String,
    pub timestamp: String,
    pub task_id: String,
    pub category: String,
    pub trial: usize,
    pub model: String,
    pub protocol: String,
    pub all_passed: bool,
    pub criteria_passed: usize,
    pub criteria_total: usize,
    pub criteria: Vec<CriterionResult>,
    pub duration_ms: i64,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub error: String,
    pub prompt_tokens: i64,
    pub cached_tokens: i64,
    pub completion_tokens: i64,
    pub cache_hit_pct: f64,
}

impl RunResult {
    pub fn to_json(&self) -> Value {
        obj(vec![
            ("run_id", s(&self.run_id)),
            ("timestamp", s(&self.timestamp)),
            ("task_id", s(&self.task_id)),
            ("category", s(&self.category)),
            ("trial", Value::Int(self.trial as i64)),
            ("model", s(&self.model)),
            ("protocol", s(&self.protocol)),
            ("all_passed", Value::Bool(self.all_passed)),
            ("criteria_passed", Value::Int(self.criteria_passed as i64)),
            ("criteria_total", Value::Int(self.criteria_total as i64)),
            (
                "criteria",
                Value::Arr(
                    self.criteria
                        .iter()
                        .map(|c| {
                            obj(vec![
                                ("name", s(&c.name)),
                                ("passed", Value::Bool(c.passed)),
                                ("detail", s(&c.detail)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("duration_ms", Value::Int(self.duration_ms)),
            ("tool_calls", Value::Int(self.tool_calls as i64)),
            ("tool_errors", Value::Int(self.tool_errors as i64)),
            ("error", s(&self.error)),
            ("prompt_tokens", Value::Int(self.prompt_tokens)),
            ("cached_tokens", Value::Int(self.cached_tokens)),
            ("completion_tokens", Value::Int(self.completion_tokens)),
            ("cache_hit_pct", Value::Float(self.cache_hit_pct)),
        ])
    }

    pub fn from_json(v: &Value) -> RunResult {
        RunResult {
            run_id: v.str_or("run_id", ""),
            timestamp: v.str_or("timestamp", ""),
            task_id: v.str_or("task_id", ""),
            category: v.str_or("category", ""),
            trial: v.opt_int("trial").unwrap_or(1) as usize,
            model: v.str_or("model", ""),
            protocol: v.str_or("protocol", ""),
            all_passed: v.opt_bool("all_passed").unwrap_or(false),
            criteria_passed: v.opt_int("criteria_passed").unwrap_or(0) as usize,
            criteria_total: v.opt_int("criteria_total").unwrap_or(0) as usize,
            criteria: v
                .get("criteria")
                .and_then(|c| c.as_arr())
                .map(|a| {
                    a.iter()
                        .map(|c| CriterionResult {
                            name: c.str_or("name", ""),
                            passed: c.opt_bool("passed").unwrap_or(false),
                            detail: c.str_or("detail", ""),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            duration_ms: v.opt_int("duration_ms").unwrap_or(0),
            tool_calls: v.opt_int("tool_calls").unwrap_or(0) as usize,
            tool_errors: v.opt_int("tool_errors").unwrap_or(0) as usize,
            error: v.str_or("error", ""),
            prompt_tokens: v.opt_int("prompt_tokens").unwrap_or(0),
            cached_tokens: v.opt_int("cached_tokens").unwrap_or(0),
            completion_tokens: v.opt_int("completion_tokens").unwrap_or(0),
            cache_hit_pct: v.opt_float("cache_hit_pct").unwrap_or(0.0),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub runs: usize,
    pub all_passed: usize,
    pub criteria_passed: usize,
    pub criteria_total: usize,
    pub all_pass_rate: f64,
    pub pooled_pass_rate: f64,
    pub avg_duration_ms: f64,
    pub avg_tool_calls: f64,
    pub total_tool_errors: usize,
}

/// Run one task in a temp project and temp state dir, then grade criteria.
pub fn run_task(cfg: &Config, task: &Task, trial: usize) -> RunResult {
    let started = Instant::now();
    let run_id = format!("{}-{}", store::new_id(), trial);
    let mut res = RunResult {
        run_id: run_id.clone(),
        timestamp: store::now_rfc3339(),
        task_id: task.id.clone(),
        category: task.category.clone(),
        trial,
        model: cfg.model.clone(),
        protocol: cfg.protocol.clone(),
        criteria_total: task.criteria.len(),
        ..Default::default()
    };
    let root = std::env::temp_dir().join(format!("stharness-eval-{}", run_id));
    let project = root.join("project");
    let home = root.join("home");
    let _ = std::fs::create_dir_all(&project);
    let _ = std::fs::create_dir_all(&home);
    for (name, content) in &task.files {
        let path = project.join(name);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&path, content);
    }
    let paths = config::paths::discover_paths_in(&home);
    let _ = paths.ensure_dirs();
    let (store_res, engine_res, project_real) = match config::store::open(paths.clone()) {
        Ok(store) => {
            let store = Arc::new(store);
            let mut agent = config::default_agent();
            agent.id = "agt_eval".into();
            agent.name = "eval".into();
            agent.url = cfg.url.clone();
            agent.key = cfg.key.clone();
            agent.protocol = if cfg.protocol.is_empty() {
                "llamacpp".into()
            } else {
                cfg.protocol.clone()
            };
            agent.model = cfg.model.clone();
            agent.effort = if cfg.effort.is_empty() {
                "auto".into()
            } else {
                cfg.effort.clone()
            };
            let _ = store.update(|c| {
                c.agents = vec![agent.clone()];
                c.agent_id = agent.id.clone();
                c.max_tool_calls = cfg.max_tool_calls.max(0);
                c.mode = "full".into();
                let _ = &project;
            });
            let real = std::fs::canonicalize(&project)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| project.to_string_lossy().to_string());
            let _ = store.update(|c| {
                c.projects = vec![real.clone()];
            });
            let sessions = match store::open(&paths.sessions) {
                Ok(s) => Arc::new(s),
                Err(_) => return res,
            };
            let files = match store::open_files(&paths.files) {
                Ok(f) => Arc::new(f),
                Err(_) => return res,
            };
            let pool = Arc::new(crate::llm::Pool::new());
            let broker = Arc::new(Broker::new(store.clone(), None));
            let engine = Engine::new(store.clone(), sessions, files, pool, broker);
            (Some(store), Some(engine), real)
        }
        Err(_) => (None, None, String::new()),
    };
    let (Some(_store), Some(engine)) = (store_res, engine_res) else {
        res.error = "Could not open the temp state".into();
        return res;
    };
    let sess = match engine.create(&project_real) {
        Ok(s) => s,
        Err(e) => {
            res.error = e.to_string();
            return res;
        }
    };
    if let Err(e) = engine.send(&sess.id, &task.prompt, &[]) {
        res.error = e.to_string();
    }
    // Wait for the turn to finish (bounded by the task timeout).
    if let Ok(live) = engine.live_for(&sess.id) {
        live.wait_idle(cfg.task_timeout);
    }
    if let Ok(final_sess) = engine.get(&sess.id) {
        let mut calls = 0usize;
        let mut errors = 0usize;
        for e in &final_sess.entries {
            if e.kind == "tool" {
                calls += 1;
                if e.content.starts_with("Error:") {
                    errors += 1;
                }
            }
            if let Some(u) = &e.usage {
                res.prompt_tokens += u.prompt;
                res.completion_tokens += u.completion;
                res.cached_tokens += u.cached.unwrap_or(0);
            }
        }
        res.tool_calls = calls;
        res.tool_errors = errors;
        if res.prompt_tokens > 0 {
            res.cache_hit_pct = (res.cached_tokens as f64 / res.prompt_tokens as f64) * 100.0;
        }
    }
    // Grade criteria.
    let project_text = project_real.clone();
    for c in &task.criteria {
        let (passed, detail) = (c.check)(&project_text);
        if passed {
            res.criteria_passed += 1;
        }
        res.criteria.push(CriterionResult {
            name: c.name.clone(),
            passed,
            detail,
        });
    }
    res.all_passed = res.criteria_passed == res.criteria_total;
    res.duration_ms = started.elapsed().as_millis() as i64;
    let _ = std::fs::remove_dir_all(&root);
    res
}

/// Aggregate JSONL trace lines into a summary.
pub fn summarise(lines: &[String]) -> Summary {
    let mut sum = Summary::default();
    let mut total_dur = 0i64;
    let mut total_calls = 0i64;
    for line in lines {
        let Ok(v) = json::parse(line) else { continue };
        let r = RunResult::from_json(&v);
        sum.runs += 1;
        if r.all_passed {
            sum.all_passed += 1;
        }
        sum.criteria_passed += r.criteria_passed;
        sum.criteria_total += r.criteria_total;
        total_dur += r.duration_ms;
        total_calls += r.tool_calls as i64;
        sum.total_tool_errors += r.tool_errors;
    }
    if sum.runs > 0 {
        sum.all_pass_rate = sum.all_passed as f64 / sum.runs as f64 * 100.0;
        sum.avg_duration_ms = total_dur as f64 / sum.runs as f64;
        sum.avg_tool_calls = total_calls as f64 / sum.runs as f64;
    }
    if sum.criteria_total > 0 {
        sum.pooled_pass_rate = sum.criteria_passed as f64 / sum.criteria_total as f64 * 100.0;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_round_trips_and_summarises() {
        let r = RunResult {
            run_id: "x".into(),
            task_id: "t".into(),
            all_passed: true,
            criteria_passed: 2,
            criteria_total: 2,
            tool_calls: 3,
            ..Default::default()
        };
        let line = json::write_compact(&r.to_json());
        let s = summarise(&[line]);
        assert_eq!(s.runs, 1);
        assert_eq!(s.all_pass_rate, 100.0);
        assert_eq!(s.pooled_pass_rate, 100.0);
        assert_eq!(s.avg_tool_calls, 3.0);
        let back = RunResult::from_json(&json::parse("{bad").unwrap_or(Value::Null));
        assert_eq!(back.task_id, "");
    }
}
