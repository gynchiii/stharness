//! Fast post-edit syntax diagnostics for the common languages. Clean files add
//! nothing; a failure adds its first lines to the write or edit result.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Run the matching checker on the file and return its note, if any.
pub fn check_file(rel: &str, path: &str, data: &[u8], root: &str) -> Option<String> {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let _ = data;
    match ext {
        "json" => check_json(path),
        "sh" | "bash" => check_cmd("sh", &["-n", path], path, Duration::from_secs(2)),
        "py" => check_cmd(
            "python3",
            &[
                "-B",
                "-c",
                "import ast,sys; ast.parse(open(sys.argv[1],'rb').read())",
                path,
            ],
            path,
            Duration::from_secs(3),
        ),
        "js" | "mjs" | "cjs" => check_cmd("node", &["--check", path], path, Duration::from_secs(3)),
        "go" => check_go(rel, path, root),
        _ => None,
    }
}

fn check_json(path: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    match crate::json::parse(&raw) {
        Ok(_) => None,
        Err(e) => Some(format!("json: line 1: {}", e)),
    }
}

fn check_cmd(bin: &str, args: &[&str], path: &str, timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    run_with_timeout(cmd, timeout, path)
}

fn check_go(rel: &str, path: &str, root: &str) -> Option<String> {
    let _ = rel;
    if !Path::new(root).join("go.mod").exists() {
        return None;
    }
    let mut cmd = Command::new("go");
    cmd.current_dir(root).args(["vet", "./..."]);
    run_with_timeout(cmd, Duration::from_secs(3), path)
}

fn run_with_timeout(mut cmd: Command, timeout: Duration, path: &str) -> Option<String> {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let started = std::time::Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            if status.success() {
                return None;
            }
            let _ = child.kill();
            let mut out = String::new();
            if let Some(mut s) = child.stderr.take() {
                use std::io::Read;
                let _ = s.read_to_string(&mut out);
            }
            if let Some(mut s) = child.stdout.take() {
                use std::io::Read;
                let _ = s.read_to_string(&mut out);
            }
            let _ = path;
            let text = out.lines().take(8).collect::<Vec<_>>().join("\n");
            if text.trim().is_empty() {
                return Some("the checker reported a problem".into());
            }
            return Some(text);
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
