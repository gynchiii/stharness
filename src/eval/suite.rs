//! The default smoke suite: eight deterministic coding and debugging tasks.

use super::eval::{Criterion, Task};

fn contains_file(name: &str, needle: &str) -> (bool, String) {
    match std::fs::read_to_string(name) {
        Ok(text) if text.contains(needle) => (true, String::new()),
        Ok(_) => (false, format!("{} does not contain {}", name, needle)),
        Err(e) => (false, format!("{}: {}", name, e)),
    }
}

fn file_exists(name: &str) -> (bool, String) {
    if std::path::Path::new(name).exists() {
        (true, String::new())
    } else {
        (false, format!("{} was not created", name))
    }
}

fn suite() -> Vec<Task> {
    let tasks = vec![
        base_task(
            "t01-hello",
            "Fix the greeting",
            "coding",
            vec![("main.py", "def greet():\n    return 'Helo'\n")],
            "Fix the typo in greet() in main.py so it returns Hello.",
            vec![Criterion {
                name: "greeting_fixed".into(),
                check: |p| contains_file(&format!("{}/main.py", p), "Hello"),
            }],
        ),
        base_task(
            "t02-json",
            "Add a JSON field",
            "coding",
            vec![("data.json", "{\n  \"name\": \"a\"\n}\n")],
            "Add \"count\": 3 to data.json keeping valid JSON.",
            vec![
                Criterion {
                    name: "has_field".into(),
                    check: |p| contains_file(&format!("{}/data.json", p), "\"count\""),
                },
                Criterion {
                    name: "valid_json".into(),
                    check: |p| match std::fs::read_to_string(format!("{}/data.json", p)) {
                        Ok(t) => match crate::json::parse(&t) {
                            Ok(_) => (true, String::new()),
                            Err(e) => (false, e.to_string()),
                        },
                        Err(e) => (false, e.to_string()),
                    },
                },
            ],
        ),
        base_task(
            "t03-rename",
            "Rename a variable",
            "refactor",
            vec![("app.js", "const oldName = 1;\nconsole.log(oldName);\n")],
            "Rename oldName to count in app.js.",
            vec![
                Criterion {
                    name: "new_name".into(),
                    check: |p| contains_file(&format!("{}/app.js", p), "count"),
                },
                Criterion {
                    name: "old_gone".into(),
                    check: |p| match std::fs::read_to_string(format!("{}/app.js", p)) {
                        Ok(t) if !t.contains("oldName") => (true, String::new()),
                        Ok(_) => (false, "oldName still present".into()),
                        Err(e) => (false, e.to_string()),
                    },
                },
            ],
        ),
        base_task(
            "t04-shell",
            "Write a script",
            "shell",
            vec![("run.sh", "#!/bin/sh\necho old\n")],
            "Create ok.sh that prints done and exits 0.",
            vec![Criterion {
                name: "script_ok".into(),
                check: |p| {
                    let path = format!("{}/ok.sh", p);
                    match std::process::Command::new("sh").arg(&path).output() {
                        Ok(o)
                            if o.status.success()
                                && String::from_utf8_lossy(&o.stdout).contains("done") =>
                        {
                            (true, String::new())
                        }
                        Ok(o) => (
                            false,
                            format!("ok.sh printed {:?}", String::from_utf8_lossy(&o.stdout)),
                        ),
                        Err(_) => (false, "ok.sh is not runnable".into()),
                    }
                },
            }],
        ),
        base_task(
            "t05-debug",
            "Fix arithmetic",
            "debug",
            vec![("calc.py", "def add(a, b):\n    return a - b\n")],
            "Fix add() in calc.py so it adds instead of subtracting.",
            vec![Criterion {
                name: "adds".into(),
                check: |p| contains_file(&format!("{}/calc.py", p), "a + b"),
            }],
        ),
        base_task(
            "t06-docs",
            "Add README",
            "docs",
            vec![("README.md", "# App\n")],
            "Add a Usage section to README.md.",
            vec![Criterion {
                name: "usage_section".into(),
                check: |p| contains_file(&format!("{}/README.md", p), "Usage"),
            }],
        ),
        base_task(
            "t07-newfile",
            "Create a module",
            "coding",
            vec![("index.go", "package main\n")],
            "Create util.go with package main and func Double(n int) int.",
            vec![
                Criterion {
                    name: "file_exists".into(),
                    check: |p| file_exists(&format!("{}/util.go", p)),
                },
                Criterion {
                    name: "func_present".into(),
                    check: |p| contains_file(&format!("{}/util.go", p), "func Double"),
                },
            ],
        ),
        base_task(
            "t08-config",
            "Set a value",
            "coding",
            vec![("config.ini", "[main]\nport=1\n")],
            "Set port to 8080 in config.ini.",
            vec![
                Criterion {
                    name: "port_set".into(),
                    check: |p| contains_file(&format!("{}/config.ini", p), "port=8080"),
                },
                Criterion {
                    name: "section_kept".into(),
                    check: |p| contains_file(&format!("{}/config.ini", p), "[main]"),
                },
            ],
        ),
    ];
    tasks
}

fn base_task(
    id: &str,
    title: &str,
    category: &str,
    files: Vec<(&str, &str)>,
    prompt: &str,
    criteria: Vec<Criterion>,
) -> Task {
    Task {
        id: id.to_string(),
        title: title.to_string(),
        category: category.to_string(),
        files: files
            .into_iter()
            .map(|(n, c)| (n.to_string(), c.to_string()))
            .collect(),
        prompt: prompt.to_string(),
        criteria,
    }
}

pub fn default_tasks() -> Vec<Task> {
    suite()
}

/// Look up a suite by name: default, hard or all.
pub fn suite_by_name(name: &str) -> Result<Vec<Task>, String> {
    match name {
        "default" => Ok(suite()),
        "hard" => Ok(super::suite_hard::hard_tasks()),
        "all" => {
            let mut all = suite();
            all.extend(super::suite_hard::hard_tasks());
            Ok(all)
        }
        other => Err(format!(
            "Unknown suite {:?}: use default, hard or all",
            other
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_suite_is_eight_tasks() {
        let list = suite();
        assert_eq!(list.len(), 8);
        let total: usize = list.iter().map(|t| t.criteria.len()).sum();
        assert_eq!(total, 12);
    }
}
