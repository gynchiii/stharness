#![allow(clippy::all)]
#![allow(deprecated)]
#![allow(unused)]
//! Command stharness: a terminal-first local coding agent backed by a model
//! server you host.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use stharness::agent::Engine;
use stharness::config::{self, paths};
use stharness::http::{self, ClientRequest};
use stharness::json;
use stharness::llm::Pool;
use stharness::perms::Broker;
use stharness::routines;
use stharness::server::{Hub, Server};
use stharness::store;
use stharness::tui;
use stharness::{service, update, Result as CResult};

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

#[cfg(windows)]
extern "system" fn on_ctrl(_ctrl_type: u32) -> i32 {
    STOP.store(true, Ordering::Relaxed);
    1
}

fn install_signals() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleCtrlHandler(
                handler: Option<extern "system" fn(u32) -> i32>,
                add: i32,
            ) -> i32;
        }
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(args) {
        eprintln!("Stharness: {}", e);
        std::process::exit(1);
    }
}

fn run(argv: Vec<String>) -> CResult<()> {
    if let Some(first) = argv.first() {
        if !first.starts_with('-') {
            match first.as_str() {
                "version" => {
                    println!(
                        "stharness {} ({}, built {}, {})",
                        stharness::VERSION,
                        stharness::COMMIT,
                        stharness::DATE,
                        stharness::RUSTC
                    );
                    return Ok(());
                }
                "update" => return update_cmd(&argv[1..]),
                "serve" => return serve_cmd(&argv[1..]),
                "service" => return service_cmd(&argv[1..]),
                "tui" => return tui_cmd(&argv[1..]),
                _ => {}
            }
        }
    }
    tui_cmd(&argv)
}

fn usage() {
    println!(
        "stharness: A terminal-first local coding agent that talks to a model server you host.\n\nUsage:\n  stharness [flags] [folder]             Open the TUI (default folder: current directory)\n  stharness serve [flags]                Run the local daemon in the foreground\n  stharness service install [flags]      Write and load the OS unit\n  stharness service uninstall            Unload and remove the OS unit\n  stharness service status               Report unit presence, run state, URL\n  stharness update [--check]             Check for and install the latest release\n  stharness version                      Print version, commit, Rust version\n\nFlags:\n  --home dir           State directory, default ~/.stharness (or $STHARNESS_HOME)\n  --session id         Open a specific session id in the TUI\n  --listen host:port   Bind address for stharness serve or service install"
    );
}

fn env_home() -> String {
    std::env::var("STHARNESS_HOME").unwrap_or_default()
}

fn discover(home: &str) -> CResult<paths::Paths> {
    if !home.is_empty() {
        let abs = std::path::absolute(home).map_err(|e| format!("Resolve {}: {}", home, e))?;
        return Ok(paths::discover_paths_in(abs));
    }
    paths::discover_paths().map_err(|e| e.into())
}

fn serve_cmd(argv: &[String]) -> CResult<()> {
    let mut listen = String::new();
    let mut home = env_home();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--listen" => {
                i += 1;
                listen = argv.get(i).cloned().unwrap_or_default();
            }
            "--home" => {
                i += 1;
                home = argv.get(i).cloned().unwrap_or_default();
            }
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            _ => {}
        }
        i += 1;
    }
    let p = discover(&home)?;
    p.ensure_dirs()
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
    let _state_lock = config::lock::lock_state(&p.home)?;
    let _sessions_lock = config::lock::lock_sessions(&p.sessions)?;
    let store = Arc::new(config::store::open(p.clone())?);
    for note in store.notes() {
        eprintln!("Config.json: {}", note);
    }
    let sessions = Arc::new(store::open(&p.sessions)?);
    let files = Arc::new(store::open_files(&p.files)?);
    let uploads = Arc::new(store::open_uploads(&p.uploads)?);
    let token = load_token(&p.token)?;
    let explicit = !listen.is_empty();
    let mut listen_addr = store.config().listen;
    if explicit {
        listen_addr = listen;
    }
    let listener = match std::net::TcpListener::bind(&listen_addr) {
        Ok(l) => l,
        Err(e) if !explicit && e.kind() == std::io::ErrorKind::AddrInUse => {
            // The configured port is taken (for example by ronto on 7332): walk
            // up until one binds, so a stale config never strands the TUI.
            let mut found = None;
            for bump in 1..=10 {
                let cand = bump_port(&listen_addr, bump);
                if let Some(c) = cand {
                    if let Ok(l) = std::net::TcpListener::bind(&c) {
                        eprintln!("Listen on {} was busy, using {}", listen_addr, c);
                        listen_addr = c;
                        found = Some(l);
                        break;
                    }
                }
            }
            match found {
                Some(l) => l,
                None => {
                    return Err(format!(
                        "Listen on {}: {}: another process may be using the port, pass --listen to choose another",
                        listen_addr, e
                    )
                    .into())
                }
            }
        }
        Err(e) => {
            return Err(format!(
                "Listen on {}: {}: another process may be using the port, pass --listen to choose another",
                listen_addr, e
            )
            .into())
        }
    };
    if !is_loopback(&listen_addr) {
        eprintln!("Listening on {}: the session token is the only access control, bind to 127.0.0.1 unless you meant this", listen_addr);
    }
    install_signals();
    STOP.store(false, Ordering::Relaxed);
    let pool = Arc::new(Pool::new());
    let hub = Arc::new(Hub::new());
    let hub_pub = hub.clone();
    let broker = Arc::new(Broker::new(
        store.clone(),
        Some(Arc::new(move |sid: &str, r: &stharness::perms::Request| {
            hub_pub.publish(sid, stharness::agent::permission_event(r));
        })),
    ));
    let engine = Engine::new(
        store.clone(),
        sessions.clone(),
        files.clone(),
        pool.clone(),
        broker.clone(),
    );
    let pub_hub = hub.clone();
    struct HubPub(Arc<Hub>);
    impl stharness::agent::Publisher for HubPub {
        fn publish(&self, session_id: &str, event: json::Value) {
            self.0.publish(session_id, event);
        }
    }
    engine.set_publisher(Arc::new(HubPub(pub_hub)));
    // No server starts here: each starts the first time a turn offers it.
    let mcp_manager = stharness::mcp::Manager::new(
        &p.home.join("mcp").to_string_lossy(),
        &p.log.to_string_lossy(),
        stharness::VERSION,
    );
    mcp_manager.configure(&store.mcp());
    engine.set_mcp(mcp_manager.clone());
    let exit = Arc::new(AtomicBool::new(false));
    let srv = Server::new(
        store.clone(),
        sessions.clone(),
        files.clone(),
        uploads.clone(),
        engine.clone(),
        broker.clone(),
        pool.clone(),
        hub.clone(),
        &token,
        &listen_addr,
        stharness::VERSION,
        exit.clone(),
    );
    {
        let warm = srv.clone();
        std::thread::spawn(move || warm.detect());
    }
    {
        let eng = engine.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            eng.watch_instructions_once();
        });
    }
    let schedule = routines::open(&p.routines.to_string_lossy(), store.clone())?;
    {
        let sched = schedule.clone();
        let eng = engine.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let _ = &stop;
        std::thread::spawn(move || {
            sched.watch(eng, Arc::new(AtomicBool::new(false)));
        });
    }
    let url = format!("http://{}/?token={}", display_host(&listen_addr), token);
    config::write_atomic(&p.url, format!("{}\n", url).as_bytes(), 0o600)?;
    println!("{}", url);
    let _ = std::io::stdout().flush();
    let shutdown = Arc::new(AtomicBool::new(false));
    let listener = listener;
    listener.set_nonblocking(true).ok();
    let handler = srv.handler();
    let sd2 = shutdown.clone();
    std::thread::spawn(move || {
        http::serve(listener, handler, sd2);
    });
    while !STOP.load(Ordering::Relaxed) && !exit.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    shutdown.store(true, Ordering::Relaxed);
    broker.cancel_all();
    hub.close();
    mcp_manager.close();
    let _ = std::fs::remove_file(&p.url);
    Ok(())
}

fn load_token(path: &Path) -> CResult<String> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        let t = raw.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    let mut buf = [0u8; 32];
    stharness::fill_random(&mut buf).map_err(|e| format!("Generate a session token: {}", e))?;
    let token = stharness::base64::encode_raw_url(&buf);
    config::write_atomic(path, format!("{}\n", token).as_bytes(), 0o600)?;
    Ok(token)
}

fn bump_port(listen: &str, by: u16) -> Option<String> {
    let (host, port) = listen.rsplit_once(':')?;
    let port: u32 = port.parse().ok()?;
    let next = port.checked_add(by as u32)?;
    if next > 65535 {
        return None;
    }
    Some(format!("{}:{}", host, next))
}

fn is_loopback(listen: &str) -> bool {
    let host = listen.split(':').next().unwrap_or("");
    host.is_empty() || host == "localhost" || host == "127.0.0.1" || host == "[::1]"
}

fn display_host(listen: &str) -> String {
    match listen.rsplit_once(':') {
        Some((host, port)) if host.is_empty() || host == "0.0.0.0" || host == "::" => {
            format!("127.0.0.1:{}", port)
        }
        _ => listen.to_string(),
    }
}

fn read_running_daemon(p: &paths::Paths) -> Option<(String, String)> {
    let raw = std::fs::read_to_string(&p.url).ok()?;
    let url = raw.trim().to_string();
    let u = http::Url::parse(&url).ok()?;
    let token = std::fs::read_to_string(&p.token).ok()?.trim().to_string();
    if token.is_empty() {
        return None;
    }
    let hostport = format!("{}:{}", u.host, u.port);
    if std::net::TcpStream::connect_timeout(
        &hostport.to_socket_addrs().ok()?.next()?,
        std::time::Duration::from_millis(300),
    )
    .is_err()
    {
        return None;
    }
    Some((format!("{}://{}", u.scheme, u.host_header()), token))
}

fn ensure_daemon(p: &paths::Paths) -> CResult<(String, String)> {
    if let Some(found) = read_running_daemon(p) {
        return Ok(found);
    }
    let _ = std::fs::remove_file(&p.url);
    p.ensure_dirs()
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
    let exe = std::env::current_exe().map_err(|e| format!("Locate the stharness binary: {}", e))?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("serve").arg("--home").arg(&p.home);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.log.join("daemon.log"));
    let err = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.log.join("daemon.err"));
    match &out {
        Ok(f) => {
            cmd.stdout(std::process::Stdio::from(f.try_clone().unwrap_or_else(
                |_| std::fs::File::open(p.log.join("daemon.log")).unwrap(),
            )));
        }
        Err(_) => {}
    }
    if let Ok(f) = &err {
        if let Ok(c) = f.try_clone() {
            cmd.stderr(std::process::Stdio::from(c));
        }
    }
    cmd.spawn()
        .map_err(|e| format!("Start the daemon in the background: {}", e))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        if let Some(found) = read_running_daemon(p) {
            return Ok(found);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(format!(
        "Started the daemon in the background, but it did not answer in time: check {}/daemon.err",
        p.log.display()
    )
    .into())
}

fn add_project(base: &str, token: &str, dir: &str) -> CResult<String> {
    let body = json::write_compact(&json::obj(vec![("path", json::s(dir))])).into_bytes();
    let req = ClientRequest::new("POST", &format!("{}/api/projects", base))
        .header("Authorization", &format!("Bearer {}", token))
        .header("Content-Type", "application/json")
        .body(body);
    let (status, _, raw) =
        http::fetch(&req).map_err(|e| format!("Add the folder {}: {}", dir, e.message))?;
    let text = String::from_utf8_lossy(&raw).to_string();
    match status {
        200 | 409 => {}
        400 => {
            let msg = json::parse(&text)
                .ok()
                .and_then(|v| v.opt_str("error"))
                .unwrap_or_else(|| text.clone());
            return Err(msg.into());
        }
        other => return Err(format!("Add the folder {}: the server said {}", dir, other).into()),
    }
    if let Ok(v) = json::parse(&text) {
        for p in v.get("projects").and_then(|p| p.as_arr()).unwrap_or(&[]) {
            if let Some(q) = p.str() {
                if q == dir || config::store::clean_path(q) == config::store::clean_path(dir) {
                    return Ok(q.to_string());
                }
            }
        }
    }
    Ok(dir.to_string())
}

fn tui_cmd(argv: &[String]) -> CResult<()> {
    let mut home = env_home();
    let mut session = String::new();
    let mut dir = String::new();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--home" => {
                i += 1;
                home = argv.get(i).cloned().unwrap_or_default();
            }
            "--session" => {
                i += 1;
                session = argv.get(i).cloned().unwrap_or_default();
            }
            "--listen" => {
                i += 1;
                i += 1;
            }
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            other if other.starts_with('-') => {}
            other => dir = other.to_string(),
        }
        i += 1;
    }
    let p = discover(&home)?;
    let (base, token) = ensure_daemon(&p)?;
    let folder = if dir.is_empty() { ".".to_string() } else { dir };
    let abs =
        std::path::absolute(&folder).map_err(|e| format!("Read the folder {}: {}", folder, e))?;
    let abs = std::fs::canonicalize(&abs).unwrap_or(abs);
    let abs_str = abs.to_string_lossy().to_string();
    let project = add_project(&base, &token, &abs_str)?;
    let home_str = p.home.to_string_lossy().to_string();
    tui::run(tui::Options {
        base,
        token,
        session,
        project,
        home_dir: home_str,
        version: stharness::VERSION.to_string(),
    })
    .map_err(|e| e.into())
}

fn update_cmd(argv: &[String]) -> CResult<()> {
    let mut home = env_home();
    let mut check_only = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--home" => {
                i += 1;
                home = argv.get(i).cloned().unwrap_or_default();
            }
            "--check" => check_only = true,
            _ => {}
        }
        i += 1;
    }
    let p = discover(&home)?;
    let client = update::Client::new(&p.home.to_string_lossy());
    if check_only {
        let info = client.check(stharness::VERSION)?;
        if !info.available {
            println!("Stharness is up to date ({}).", info.current);
        } else {
            println!(
                "Update available: {} -> {} ({})\nRun `stharness update` to install.",
                info.current, info.latest, info.release_url
            );
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| format!("Locate current binary: {}", e))?;
    let info = client.apply(stharness::VERSION, &exe.to_string_lossy())?;
    if !info.available {
        println!(
            "Stharness is already on the latest release ({}).",
            info.current
        );
        return Ok(());
    }
    println!(
        "Updated stharness {} -> {} (SHA-256 verified).\nRestart stharness (and any background stharness serve) to use the new binary.",
        info.current, info.latest
    );
    Ok(())
}

fn service_cmd(argv: &[String]) -> CResult<()> {
    if argv.is_empty() {
        return Err("Service needs a subcommand: install, uninstall or status".into());
    }
    let sub = argv[0].as_str();
    let mut listen = String::new();
    let mut home = env_home();
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--listen" => {
                i += 1;
                listen = argv.get(i).cloned().unwrap_or_default();
            }
            "--home" => {
                i += 1;
                home = argv.get(i).cloned().unwrap_or_default();
            }
            _ => {}
        }
        i += 1;
    }
    let p = discover(&home)?;
    let home_str = p.home.to_string_lossy().to_string();
    match sub {
        "install" => {
            p.ensure_dirs()
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let spec = service::new_spec(&home_str, &listen)?;
            let path = service::install(&spec)?;
            if cfg!(target_os = "linux") {
                println!("If you want this running without a login session: loginctl enable-linger $USER");
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Ok(raw) = std::fs::read_to_string(&p.url) {
                    println!("Installed and running at {}", raw.trim());
                    let _ = path;
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            println!(
                "Installed, but no URL appeared: check {}/daemon.err",
                p.log.display()
            );
            Ok(())
        }
        "uninstall" => {
            service::uninstall(&home_str)?;
            println!(
                "Removed the unit. Config, token and sessions are still in {}",
                home_str
            );
            Ok(())
        }
        "status" => {
            let st = service::report(&home_str);
            println!("Unit      {}", st.unit);
            let state = if st.running {
                "Running"
            } else if st.installed {
                "Installed, not running"
            } else {
                "Not installed"
            };
            println!("State     {}", state);
            println!("URL       {}", st.url);
            println!("Token     {} (delete to rotate)", p.token.display());
            println!("Logs      {}/daemon.log", p.log.display());
            std::process::exit(if st.running {
                0
            } else if st.installed {
                3
            } else {
                4
            });
        }
        other => {
            return Err(format!(
                "No service subcommand {:?}: try install, uninstall or status",
                other
            )
            .into())
        }
    }
}

use std::net::ToSocketAddrs;
