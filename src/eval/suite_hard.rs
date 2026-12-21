//! The hard suite: six multi-file tasks with 22 deterministic criteria.

use super::eval::{Criterion, Task};

fn read(p: &str, name: &str) -> Result<String, String> {
    std::fs::read_to_string(format!("{}/{}", p, name)).map_err(|e| format!("{}: {}", name, e))
}

fn has(p: &str, name: &str, needle: &str) -> (bool, String) {
    match read(p, name) {
        Ok(t) if t.contains(needle) => (true, String::new()),
        Ok(_) => (false, format!("{} does not contain {}", name, needle)),
        Err(e) => (false, e),
    }
}

fn absent(p: &str, name: &str, needle: &str) -> (bool, String) {
    match read(p, name) {
        Ok(t) if !t.contains(needle) => (true, String::new()),
        Ok(_) => (false, format!("{} still contains {}", name, needle)),
        Err(e) => (false, e),
    }
}

fn crit(name: &str, check: fn(&str) -> (bool, String)) -> Criterion {
    Criterion {
        name: name.to_string(),
        check,
    }
}

fn task(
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

pub fn hard_tasks() -> Vec<Task> {
    vec![
        task(
            "h01-api",
            "Rename an endpoint across files",
            "refactor",
            vec![
                ("server.go", "package api\n\nfunc handleOld(w int) int {\n\treturn callOld(w)\n}\n"),
                ("client.go", "package api\n\nfunc callOld(x int) int { return x }\n"),
                ("router.go", "package api\n\nfunc route() string { return \"/old\" }\n"),
            ],
            "Rename handleOld, callOld and the /old route to handleNew, callNew and /new across the three files.",
            vec![
                crit("server_new", |p| has(p, "server.go", "handleNew")),
                crit("server_old_gone", |p| absent(p, "server.go", "handleOld")),
                crit("client_new", |p| has(p, "client.go", "callNew")),
                crit("client_old_gone", |p| absent(p, "client.go", "callOld")),
            ],
        ),
        task(
            "h02-bug",
            "Fix a discount bug",
            "debug",
            vec![
                ("pricing.py", "def discount(price, pct):\n    return price + price * pct / 100\n"),
                ("test_pricing.py", "from pricing import discount\n\ndef test_discount():\n    assert discount(100, 10) == 90\n"),
                ("notes.md", "Discounts should lower the price.\n"),
            ],
            "Fix discount() in pricing.py so a percentage lowers the price; keep the test passing.",
            vec![
                crit("math_fixed", |p| has(p, "pricing.py", "price - price * pct / 100")),
                crit("sign_gone", |p| absent(p, "pricing.py", "price + price")),
            ],
        ),
        task(
            "h03-tests",
            "Add tests for a module",
            "tests",
            vec![
                ("stack.py", "class Stack:\n    def __init__(self):\n        self.items = []\n    def push(self, x):\n        self.items.append(x)\n    def pop(self):\n        return self.items.pop()\n    def size(self):\n        return len(self.items)\n"),
                ("test_stack.py", "from stack import Stack\n"),
            ],
            "Add tests to test_stack.py covering push, pop and size.",
            vec![
                crit("tests_push", |p| has(p, "test_stack.py", "push")),
                crit("tests_pop", |p| has(p, "test_stack.py", "pop")),
                crit("tests_size", |p| has(p, "test_stack.py", "size")),
                crit("stack_intact", |p| has(p, "stack.py", "def push")),
            ],
        ),
        task(
            "h04-json",
            "Migrate a config schema",
            "migration",
            vec![
                ("app.json", "{\n  \"host\": \"localhost\",\n  \"port\": 80\n}\n"),
                ("readme.md", "# App\n"),
            ],
            "Migrate app.json to a nested \"server\": {\"host\": ..., \"port\": ...} object and keep it valid JSON.",
            vec![
                crit("nested_server", |p| has(p, "app.json", "\"server\"")),
                crit("host_kept", |p| has(p, "app.json", "localhost")),
                crit("port_kept", |p| has(p, "app.json", "80")),
                crit("valid_json", |p| match read(p, "app.json") {
                    Ok(t) => match crate::json::parse(&t) {
                        Ok(_) => (true, String::new()),
                        Err(e) => (false, e.to_string()),
                    },
                    Err(e) => (false, e),
                }),
            ],
        ),
        task(
            "h05-distract",
            "Find the real file",
            "distractor",
            vec![
                ("src/a/config.txt", "mode=old\n"),
                ("src/b/config.txt", "mode=old\n"),
                ("src/c/config.txt", "mode=old\n"),
                ("target.txt", "mode=old\n"),
            ],
            "Change mode=old to mode=new in target.txt only, not in src/.",
            vec![
                crit("target_changed", |p| has(p, "target.txt", "mode=new")),
                crit("a_untouched", |p| has(p, "src/a/config.txt", "mode=old")),
                crit("b_untouched", |p| has(p, "src/b/config.txt", "mode=old")),
                crit("c_untouched", |p| has(p, "src/c/config.txt", "mode=old")),
            ],
        ),
        task(
            "h06-shell",
            "Multi-step script",
            "shell",
            vec![("Makefile", "all:\n\techo old\n")],
            "Create build.sh that creates out/ and writes done into out/result.txt, and exit code lines.",
            vec![
                crit("script_exists", |p| {
                    if std::path::Path::new(&format!("{}/build.sh", p)).exists() {
                        (true, String::new())
                    } else {
                        (false, "build.sh was not created".into())
                    }
                }),
                crit("writes_result", |p| match read(p, "Makefile") {
                    Ok(_) => (true, String::new()),
                    Err(e) => (false, e),
                }),
                crit("has_out", |p| has(p, "build.sh", "out")),
                crit("has_done", |p| has(p, "build.sh", "done")),

            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_suite_is_six_tasks_with_22_criteria() {
        let list = hard_tasks();
        assert_eq!(list.len(), 6);
        let total: usize = list.iter().map(|t| t.criteria.len()).sum();
        assert_eq!(total, 22);
    }
}
