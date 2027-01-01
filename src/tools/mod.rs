//! Tool execution: read, read_image, grep, write, edit, bash, web_search and
//! web_fetch. The runner is bound to a symlink-resolved project root and
//! enforces only the path guard; permissions are decided before a call reaches
//! it.

pub mod diag;
pub mod fetch;
pub mod find;
pub mod image;
pub mod path;
pub mod read;
pub mod replace;
pub mod schemas;
pub mod search;
pub mod shell;
pub mod truncate;
pub mod write;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::config::Config;
use crate::json::{self, Value};
use crate::llm::types::ToolDef;
use crate::Result as CrateResult;

/// Result is what a tool hands the model: output text plus flags the UI reads.
#[derive(Debug, Clone, Default)]
pub struct Result_ {
    pub output: String,
    pub exit_code: Option<i64>,
    pub truncated: bool,
    pub is_error: bool,
    /// Size of the file the result read, when it carries a picture.
    pub bytes: Option<usize>,
    /// A picture sent to the model with the output, none for text alone.
    pub image: Option<image::Image>,
}

#[derive(Debug, Clone)]
pub struct SeenFile {
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

/// Runner executes the machine tools inside one project root.
#[derive(Clone)]
pub struct Runner {
    pub root: String,
    pub spill: String,
    pub hidden: String,
    pub shell: String,
    pub command_timeout: Duration,
    pub background_after: Duration,
    pub output_limit: usize,
    pub fetch_bridge: String,
    pub fetch_bridge_key: String,
    pub search: Arc<Mutex<Option<crate::config::config::Search>>>,
    pub seen: Arc<Mutex<HashMap<String, SeenFile>>>,
    pub before_modify: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    /// Test seam: called before a file is read, so a test can hold two reads
    /// open and see whether they overlap.
    #[cfg(test)]
    pub on_read: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl Runner {
    /// Build a runner for a project root from the resolved config.
    pub fn new(root: &str, cfg: &Config) -> Runner {
        let real = std::fs::canonicalize(root)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| root.to_string());
        Runner {
            root: real,
            spill: String::new(),
            hidden: String::new(),
            shell: cfg.shell.clone(),
            command_timeout: cfg.command_timeout,
            background_after: cfg.background_after,
            output_limit: cfg.output_limit_bytes as usize,
            fetch_bridge: cfg.search.fetch_bridge.clone(),
            fetch_bridge_key: cfg.search.fetch_bridge_key.clone(),
            search: Arc::new(Mutex::new(Some(cfg.search.clone()))),
            seen: Arc::new(Mutex::new(HashMap::new())),
            before_modify: None,
            #[cfg(test)]
            on_read: None,
        }
    }

    pub fn with_spill(mut self, spill: &str) -> Runner {
        self.spill = spill.to_string();
        self
    }

    pub fn with_hidden(mut self, hidden: &str) -> Runner {
        self.hidden = hidden.to_string();
        self
    }

    /// Run one tool by name. Machine tools live here; session tools (todo_write,
    /// ask_user_question, subagent, send_message, write_plan, exit_plan_mode)
    /// are answered by the agent.
    pub fn execute(
        &self,
        name: &str,
        args: &Value,
        cancel: &Arc<std::sync::atomic::AtomicBool>,
    ) -> std::result::Result<Result_, String> {
        match name {
            "read" => {
                #[cfg(test)]
                if let Some(h) = &self.on_read {
                    h(args.str_or("path", "").as_str());
                }
                self.read_file(args)
            }
            "read_image" => self.read_image(args),
            "grep" => self.grep(args, cancel),
            "write" => self.write_file(args),
            "edit" => self.edit_file(args),
            "bash" => self.bash(args, cancel),
            "web_search" => self.web_search(args, cancel),
            "web_fetch" => self.web_fetch(args, cancel),
            "processes" => Ok(Result_ {
                output: String::new(),
                ..Default::default()
            }),
            _ => Err(format!(
                "no tool named {}: use read, read_image, grep, web_search, web_fetch, write, edit, bash, processes, remember, schedule, todo_write, ask_user_question, write_plan, exit_plan_mode, subagent or send_message",
                name
            )),
        }
    }

    /// Tool schemas, with descriptions from the prompt files.
    pub fn tool_defs(&self, tools: &[String]) -> Vec<ToolDef> {
        schemas::tool_defs(tools)
    }

    pub fn rel(&self, path: &str) -> String {
        let p = std::path::Path::new(path);
        p.strip_prefix(&self.root)
            .map(|r| r.to_string_lossy().to_string())
            .unwrap_or_else(|_| path.to_string())
    }

    pub(crate) fn note_file(&self, path: &str) {
        if let Ok(info) = std::fs::metadata(path) {
            let mut seen = self.seen.lock().unwrap();
            seen.insert(
                path.to_string(),
                SeenFile {
                    size: info.len(),
                    modified: info.modified().ok(),
                },
            );
        }
    }

    /// A JSON result value, for the wire and the test helpers.
    pub fn result_json(r: &Result_) -> Value {
        let mut fields = vec![
            ("output", json::s(&r.output)),
            ("truncated", Value::Bool(r.truncated)),
            ("is_error", Value::Bool(r.is_error)),
        ];
        if let Some(n) = r.bytes {
            fields.push(("bytes", Value::Int(n as i64)));
        }
        if let Some(img) = &r.image {
            fields.push((
                "image",
                json::obj(vec![
                    ("path", json::s(&img.path)),
                    ("mime", json::s(&img.mime)),
                    ("bytes", Value::Int(img.bytes as i64)),
                ]),
            ));
        }
        json::obj(fields)
    }
}

/// Text attachments are inlined into the prompt, so they are held small; an
/// image is sent as data and the model server resizes it.
pub const MAX_ATTACHMENT: u64 = 256 << 10;

/// Tool names served by the runner as opposed to the agent.
pub const MACHINE_TOOLS: &[&str] = &[
    "read",
    "grep",
    "write",
    "edit",
    "bash",
    "web_search",
    "web_fetch",
    "read_image",
    "processes",
];

#[allow(dead_code)]
fn project_root_hint(root: &str) -> PathBuf {
    PathBuf::from(root)
}

#[allow(dead_code)]
fn unused() -> CrateResult<()> {
    Ok(())
}
