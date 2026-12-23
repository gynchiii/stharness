//! Service units rendered as a pure function of paths, testable on any OS.

use std::path::Path;
use std::process::Command;

pub const LABEL: &str = "io.stharness.daemon";
pub const UNIT_NAME: &str = "stharness.service";

#[derive(Debug, Clone)]
pub struct Spec {
    pub bin: String,
    pub home: String,
    pub log: String,
    pub path_env: String,
    pub listen: String,
}

/// Resolve the binary, home and log folder a unit needs.
pub fn new_spec(home: &str, listen: &str) -> Result<Spec, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Locate the stharness binary: {}", e))?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let mut path_env = String::from("/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
    if let Some(dir) = exe.parent() {
        path_env = format!("{}:{}", dir.display(), path_env);
    }
    if let Ok(existing) = std::env::var("PATH") {
        path_env = format!("{}:{}", path_env, existing);
    }
    Ok(Spec {
        bin: exe.to_string_lossy().to_string(),
        home: home.to_string(),
        log: Path::new(home).join("log").to_string_lossy().to_string(),
        path_env,
        listen: listen.to_string(),
    })
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Render the launchd plist or systemd unit without touching the filesystem.
pub fn unit_text(spec: &Spec, goos: &str) -> String {
    if goos == "linux" {
        let exec = if spec.listen.is_empty() {
            format!("{} serve --home {}", spec.bin, spec.home)
        } else {
            format!(
                "{} serve --home {} --listen {}",
                spec.bin, spec.home, spec.listen
            )
        };
        format!(
            "[Unit]\nDescription=Stharness local coding agent daemon\nAfter=network.target\n\n[Service]\nType=simple\nExecStart={}\nEnvironment=PATH={}\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n",
            exec, spec.path_env
        )
    } else {
        let args = if spec.listen.is_empty() {
            vec![
                spec.bin.clone(),
                "serve".to_string(),
                "--home".to_string(),
                spec.home.clone(),
            ]
        } else {
            vec![
                spec.bin.clone(),
                "serve".to_string(),
                "--home".to_string(),
                spec.home.clone(),
                "--listen".to_string(),
                spec.listen.clone(),
            ]
        };
        let mut items = String::new();
        for a in &args {
            items.push_str(&format!("    <string>{}</string>\n", xml(a)));
        }
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>{}</string>\n  <key>ProgramArguments</key>\n  <array>\n{}  </array>\n  <key>EnvironmentVariables</key>\n  <dict>\n    <key>PATH</key>\n    <string>{}</string>\n  </dict>\n  <key>StandardOutPath</key>\n  <string>{}/daemon.log</string>\n  <key>StandardErrorPath</key>\n  <string>{}/daemon.err</string>\n  <key>RunAtLoad</key>\n  <true/>\n  <key>KeepAlive</key>\n  <true/>\n</dict>\n</plist>\n",
            LABEL,
            items,
            xml(&spec.path_env),
            xml(&spec.log),
            xml(&spec.log)
        )
    }
}

fn unit_path(home: &str) -> String {
    let home_dir = std::env::var("HOME").unwrap_or_default();
    if cfg!(target_os = "macos") || std::env::consts::OS == "macos" {
        format!("{}/Library/LaunchAgents/{}.plist", home_dir, LABEL)
    } else {
        let _ = home;
        format!("{}/.config/systemd/user/{}", home_dir, UNIT_NAME)
    }
}

fn run(cmd: &str, args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .map_err(|e| format!("{} {}: {}", cmd, args.join(" "), e))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string();
    if out.status.success() {
        Ok(text)
    } else if text.is_empty() {
        Err(format!("{} {}: exited {}", cmd, args.join(" "), out.status))
    } else {
        Err(text)
    }
}

/// Install the OS unit atomically, then load it.
pub fn install(spec: &Spec) -> Result<String, String> {
    if spec.bin.starts_with("/tmp") || spec.bin.starts_with("/var/folders") {
        return Err(
            "The binary lives in a temp directory: install it somewhere permanent first".into(),
        );
    }
    let path = unit_path(&spec.home);
    if let Some(dir) = Path::new(&path).parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Create {}: {}", dir.display(), e))?;
    }
    let os = if std::env::consts::OS == "macos" {
        "darwin"
    } else {
        std::env::consts::OS
    };
    #[cfg(not(unix))]
    {
        let _ = (path, os);
        return Err(
            "Service install is supported on macOS and Linux: run stharness directly to auto-start the daemon"
                .into(),
        );
    }
    #[cfg(unix)]
    {
        let text = unit_text(spec, os);
        crate::config::write_atomic(&path, text.as_bytes(), 0o644)?;
        if os == "darwin" {
            let domain = format!("gui/{}", unsafe { libc::getuid() });
            let _ = run("launchctl", &["bootout", &domain, &path]);
            let _ = run("launchctl", &["enable", &format!("{}/{}", domain, LABEL)]);
            run("launchctl", &["bootstrap", &domain, &path])?;
            let _ = run(
                "launchctl",
                &["kickstart", "-k", &format!("{}/{}", domain, LABEL)],
            );
        } else {
            let _ = run("systemctl", &["--user", "daemon-reload"]);
            run("systemctl", &["--user", "enable", "--now", UNIT_NAME])?;
        }
        Ok(path)
    }
}

/// Unload and remove the unit, leaving config, token and sessions.
pub fn uninstall(home: &str) -> Result<String, String> {
    let path = unit_path(home);
    let os = if std::env::consts::OS == "macos" {
        "darwin"
    } else {
        std::env::consts::OS
    };
    #[cfg(unix)]
    {
        if os == "darwin" {
            let domain = format!("gui/{}", unsafe { libc::getuid() });
            let _ = run("launchctl", &["bootout", &domain, &path]);
        } else {
            let _ = run("systemctl", &["--user", "disable", "--now", UNIT_NAME]);
        }
    }
    #[cfg(not(unix))]
    let _ = os;
    let _ = std::fs::remove_file(home_url(home));
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Remove {}: {}", path, e)),
    }
    Ok(path)
}

fn home_url(home: &str) -> String {
    format!("{}/url", home)
}

#[derive(Debug, Clone)]
pub struct Report {
    pub unit: String,
    pub installed: bool,
    pub running: bool,
    pub detail: String,
    pub url: String,
}

pub fn report(home: &str) -> Report {
    let path = unit_path(home);
    let installed = Path::new(&path).exists();
    let url = std::fs::read_to_string(home_url(home))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let running = !url.is_empty();
    Report {
        unit: path,
        installed,
        running,
        detail: String::new(),
        url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        Spec {
            bin: "/opt/stharness".into(),
            home: "/Users/x/.stharness".into(),
            log: "/Users/x/.stharness/log".into(),
            path_env: "/opt:/usr/bin".into(),
            listen: "127.0.0.1:7333".into(),
        }
    }

    #[test]
    fn renders_launchd_and_systemd() {
        let plist = unit_text(&spec(), "darwin");
        assert!(plist.contains("<string>io.stharness.daemon</string>"));
        assert!(plist.contains("<string>/opt/stharness</string>"));
        assert!(plist.contains("--listen"));
        let unit = unit_text(&spec(), "linux");
        assert!(unit.contains(
            "ExecStart=/opt/stharness serve --home /Users/x/.stharness --listen 127.0.0.1:7333"
        ));
        assert!(unit.contains("Environment=PATH=/opt:/usr/bin"));
    }

    #[test]
    fn escapes_xml() {
        let mut s = spec();
        s.home = "/a&b<c".into();
        let plist = unit_text(&s, "darwin");
        assert!(plist.contains("/a&amp;b&lt;c"));
    }
}
