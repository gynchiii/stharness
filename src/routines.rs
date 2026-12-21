//! Scheduled routines: prompts run on a daily, weekday, weekly or once cadence
//! while the daemon is active, stored in routines.json.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::agent::Engine;
use crate::config::Store;
use crate::json::{self, obj, s, Value};
use crate::Result as CrateResult;

#[derive(Debug, Clone, Default)]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub repeat: String,
    pub time: String,
    pub day: String,
    pub date: String,
    pub project: String,
    pub enabled: bool,
    pub last_run: String,
}

impl Routine {
    pub fn to_json(&self) -> Value {
        obj(vec![
            ("id", s(&self.id)),
            ("name", s(&self.name)),
            ("prompt", s(&self.prompt)),
            ("repeat", s(&self.repeat)),
            ("time", s(&self.time)),
            ("day", s(&self.day)),
            ("date", s(&self.date)),
            ("project", s(&self.project)),
            ("enabled", Value::Bool(self.enabled)),
            ("last_run", s(&self.last_run)),
        ])
    }

    pub fn from_json(v: &Value) -> Routine {
        Routine {
            id: v.str_or("id", ""),
            name: v.str_or("name", ""),
            prompt: v.str_or("prompt", ""),
            repeat: v.str_or("repeat", "daily"),
            time: v.str_or("time", "09:00"),
            day: v.str_or("day", ""),
            date: v.str_or("date", ""),
            project: v.str_or("project", ""),
            enabled: v.opt_bool("enabled").unwrap_or(true),
            last_run: v.str_or("last_run", ""),
        }
    }
}

pub struct Routines {
    path: String,
    store: Arc<Store>,
    items: Mutex<Vec<Routine>>,
}

pub fn open(path: &str, store: Arc<Store>) -> CrateResult<Arc<Routines>> {
    let mut items = Vec::new();
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(v) = json::parse(&raw) {
            for it in v.get("routines").and_then(|r| r.as_arr()).unwrap_or(&[]) {
                items.push(Routine::from_json(it));
            }
        }
    }
    Ok(Arc::new(Routines {
        path: path.to_string(),
        store,
        items: Mutex::new(items),
    }))
}

impl Routines {
    pub fn list(&self) -> Vec<Routine> {
        self.items.lock().unwrap().clone()
    }

    pub fn save(&self, r: Routine) -> CrateResult<Routine> {
        let mut held = self.items.lock().unwrap();
        let mut r = r;
        if r.id.is_empty() {
            r.id = crate::store::new_id();
        }
        if let Some(existing) = held.iter_mut().find(|x| x.id == r.id) {
            *existing = r.clone();
        } else {
            held.push(r.clone());
        }
        self.persist(&held)?;
        Ok(r)
    }

    pub fn delete(&self, id: &str) -> CrateResult<()> {
        let mut held = self.items.lock().unwrap();
        held.retain(|x| x.id != id);
        self.persist(&held)
    }

    fn persist(&self, items: &[Routine]) -> CrateResult<()> {
        let v = obj(vec![(
            "routines",
            Value::Arr(items.iter().map(|r| r.to_json()).collect()),
        )]);
        let text = json::write_indent(&v) + "\n";
        crate::config::write_atomic(&self.path, text.as_bytes(), 0o600).map_err(|e| e.into())
    }

    /// Watch for due routines and run them as a new session on their project.
    pub fn watch(self: &Arc<Self>, engine: Arc<Engine>, stop: Arc<AtomicBool>) {
        while !stop.load(Ordering::Relaxed) {
            let now = crate::store::now_rfc3339();
            let today = &now[..10];
            let time_now = &now[11..16];
            let weekday = weekday_of(today);
            let mut due = Vec::new();
            {
                let held = self.items.lock().unwrap();
                for r in held.iter() {
                    if !r.enabled || r.prompt.trim().is_empty() || r.time.is_empty() {
                        continue;
                    }
                    if r.last_run.starts_with(today) {
                        continue;
                    }
                    if r.time.as_str() > time_now {
                        continue;
                    }
                    let ok = match r.repeat.as_str() {
                        "once" => !r.date.is_empty() && r.date.as_str() <= today,
                        "daily" => true,
                        "weekdays" => !matches!(weekday, 0 | 6),
                        "weekly" => {
                            !r.day.is_empty() && r.day.eq_ignore_ascii_case(weekday_name(weekday))
                        }
                        _ => false,
                    };
                    if ok {
                        due.push(r.clone());
                    }
                }
            }
            for mut r in due {
                if r.project.is_empty() {
                    r.project = self
                        .store
                        .config()
                        .projects
                        .first()
                        .cloned()
                        .unwrap_or_default();
                }
                if let Ok(sess) = engine.create(&r.project) {
                    let _ = engine.send(&sess.id, &r.prompt, &[]);
                }
                let mut held = self.items.lock().unwrap();
                if let Some(existing) = held.iter_mut().find(|x| x.id == r.id) {
                    existing.last_run = now.clone();
                }
                let _ = self.persist(&held);
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    }
}

fn weekday_of(date: &str) -> u8 {
    // 0 Sunday .. 6 Saturday (Zeller-like via days since epoch).
    let Some(y) = date.get(0..4).and_then(|x| x.parse::<i64>().ok()) else {
        return 1;
    };
    let m = date
        .get(5..7)
        .and_then(|x| x.parse::<i64>().ok())
        .unwrap_or(1);
    let d = date
        .get(8..10)
        .and_then(|x| x.parse::<i64>().ok())
        .unwrap_or(1);
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let k = y % 100;
    let j = y / 100;
    let h = (d + (13 * (m + 1)) / 5 + k + k / 4 + j / 4 + 5 * j) % 7;
    ((h + 6) % 7) as u8
}

fn weekday_name(w: u8) -> &'static str {
    ["sun", "mon", "tue", "wed", "thu", "fri", "sat"][w as usize % 7]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_weekday() {
        assert_eq!(weekday_name(weekday_of("2026-12-20")), "sun");
        assert_eq!(weekday_name(weekday_of("2026-12-21")), "mon");
    }
}
