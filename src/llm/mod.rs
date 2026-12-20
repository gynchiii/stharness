//! Package llm talks to one model server. It holds the types a turn is made
//! of, the HTTP and SSE transport, and the registry of protocols. Each
//! protocol is a backend in its own file and nothing here names one.

use std::sync::Mutex;

pub mod stream;
pub mod types;
pub use types::*;

/// Protocol kinds are registered by each backend module through this table.
pub mod backend;

#[derive(Debug, Clone)]
pub struct Spec {
    pub name: String,
    pub label: String,
    pub hint: String,
    pub sampling: Vec<String>,
    pub order: i32,
    pub default: bool,
}

static BUILT: Mutex<Option<Vec<Spec>>> = Mutex::new(None);

fn specs() -> Vec<Spec> {
    let mut held = BUILT.lock().unwrap();
    if held.is_none() {
        *held = Some(backend::specs());
    }
    let mut list = held.clone().unwrap();
    list.sort_by(|a, b| {
        if a.order != b.order {
            a.order.cmp(&b.order)
        } else {
            a.name.cmp(&b.name)
        }
    });
    list
}

pub fn protocols() -> Vec<Spec> {
    specs()
}

pub fn valid_protocol(name: &str) -> bool {
    specs().iter().any(|s| s.name == name)
}

pub fn default_protocol() -> String {
    let all = specs();
    if let Some(s) = all.iter().find(|s| s.default) {
        return s.name.clone();
    }
    all.first().map(|s| s.name.clone()).unwrap_or_default()
}

pub fn protocol_names() -> String {
    let names: Vec<String> = specs().iter().map(|s| s.name.clone()).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {}", rest.join(", "), last),
        _ => names.join(", "),
    }
}

pub fn key(url: &str, key: &str, protocol: &str) -> String {
    format!("{}\n{}\n{}", url, key, protocol)
}
