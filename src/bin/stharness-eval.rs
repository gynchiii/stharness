#![allow(clippy::all)]
#![allow(deprecated)]
#![allow(unused)]
//! Command stharness-eval: deterministic benchmark and JSONL trace runner.

use std::io::Write;

use stharness::eval::*;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("Stharness-eval: {}", e);
        std::process::exit(1);
    }
}

fn usage() {
    println!(
        "stharness-eval: Deterministic benchmark and JSONL trace runner for Stharness.\n\nUsage:\n  stharness-eval list [-suite default|hard|all]       List benchmark tasks\n  stharness-eval run [flags]                          Run tasks against a model server\n  stharness-eval compare <base.jsonl> <cand.jsonl>    Compare two trace files"
    );
}

fn run(argv: &[String]) -> Result<(), String> {
    let Some(first) = argv.first() else {
        usage();
        return Ok(());
    };
    match first.as_str() {
        "list" => list_cmd(&argv[1..]),
        "run" => run_cmd(&argv[1..]),
        "compare" => compare_cmd(&argv[1..]),
        "-h" | "--help" | "help" => {
            usage();
            Ok(())
        }
        other => Err(format!(
            "Unknown subcommand {:?}: use list, run or compare",
            other
        )),
    }
}

fn list_cmd(argv: &[String]) -> Result<(), String> {
    let mut suite = "default".to_string();
    let mut i = 0;
    while i < argv.len() {
        if argv[i] == "-suite" || argv[i] == "--suite" {
            i += 1;
            suite = argv.get(i).cloned().unwrap_or_default();
        }
        i += 1;
    }
    let tasks = suite_by_name(&suite)?;
    for t in &tasks {
        println!(
            "{:<28} [{:<15}] {} ({} criteria)",
            t.id,
            t.category,
            t.title,
            t.criteria.len()
        );
    }
    Ok(())
}

fn run_cmd(argv: &[String]) -> Result<(), String> {
    let mut cfg = Config {
        trials: 1,
        task_timeout: std::time::Duration::from_secs(180),
        max_tool_calls: 30,
        ..Default::default()
    };
    let mut suite = "default".to_string();
    let mut tasks_filter = String::new();
    let mut home = std::env::var("STHARNESS_HOME").unwrap_or_default();
    let mut i = 0;
    while i < argv.len() {
        let take = |i: &mut usize| -> String {
            *i += 1;
            argv.get(*i).cloned().unwrap_or_default()
        };
        match argv[i].as_str() {
            "--url" => cfg.url = take(&mut i),
            "--key" => cfg.key = take(&mut i),
            "--protocol" => cfg.protocol = take(&mut i),
            "--model" => cfg.model = take(&mut i),
            "--effort" => cfg.effort = take(&mut i),
            "--suite" => suite = take(&mut i),
            "--tasks" => tasks_filter = take(&mut i),
            "--out" => cfg.out_path = take(&mut i),
            "--trials" => cfg.trials = take(&mut i).parse().unwrap_or(1),
            "--timeout" => {
                cfg.task_timeout =
                    std::time::Duration::from_secs(take(&mut i).parse().unwrap_or(180))
            }
            "--max-calls" => cfg.max_tool_calls = take(&mut i).parse().unwrap_or(30),
            "--home" => home = take(&mut i),
            _ => {}
        }
        i += 1;
    }
    // Fill missing connection fields from the active agent.
    if cfg.url.is_empty() || cfg.model.is_empty() {
        let p = if home.is_empty() {
            stharness::config::paths::discover_paths().map_err(|e| e.to_string())?
        } else {
            stharness::config::paths::discover_paths_in(&home)
        };
        if let Ok(store) = stharness::config::store::open(p) {
            let c = store.config();
            if let Some(a) = c.agent() {
                if cfg.url.is_empty() {
                    cfg.url = a.url.clone();
                }
                if cfg.key.is_empty() {
                    cfg.key = a.key.clone();
                }
                if cfg.protocol.is_empty() {
                    cfg.protocol = a.protocol.clone();
                }
                if cfg.model.is_empty() {
                    cfg.model = a.model.clone();
                }
                if cfg.effort.is_empty() {
                    cfg.effort = a.effort.clone();
                }
            }
        }
    }
    let tasks: Vec<Task> = suite_by_name(&suite)?
        .into_iter()
        .filter(|t| tasks_filter.is_empty() || tasks_filter.split(',').any(|x| x.trim() == t.id))
        .collect();
    if tasks.is_empty() {
        return Err("No tasks to run".into());
    }
    let out_path = if cfg.out_path.is_empty() {
        let home_dir = if home.is_empty() {
            stharness::config::paths::discover_paths_in("").home
        } else {
            std::path::PathBuf::from(&home)
        };
        format!(
            "{}/eval/{}.jsonl",
            home_dir.display(),
            stharness::store::new_id()
        )
    } else {
        cfg.out_path.clone()
    };
    if let Some(dir) = std::path::Path::new(&out_path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&out_path)
        .map_err(|e| format!("Open {}: {}", out_path, e))?;
    let mut lines = Vec::new();
    for t in &tasks {
        for trial in 1..=cfg.trials.max(1) {
            let r = run_task(&cfg, t, trial);
            let line = stharness::json::write_compact(&r.to_json());
            let _ = writeln!(file, "{}", line);
            println!(
                "{:<28} trial {} {}/{} {}",
                r.task_id,
                trial,
                r.criteria_passed,
                r.criteria_total,
                if r.all_passed { "PASS" } else { "FAIL" }
            );
            lines.push(line);
        }
    }
    let s = summarise(&lines);
    println!(
        "Runs {} · all-pass {:.1}% · pooled {:.1}% · avg {:.0} ms · avg {:.1} tool calls",
        s.runs, s.all_pass_rate, s.pooled_pass_rate, s.avg_duration_ms, s.avg_tool_calls
    );
    println!("Trace: {}", out_path);
    Ok(())
}

fn compare_cmd(argv: &[String]) -> Result<(), String> {
    if argv.len() < 2 {
        return Err("compare needs two trace files: base and cand".into());
    }
    let base = summarise(&read_lines(&argv[0])?);
    let cand = summarise(&read_lines(&argv[1])?);
    println!(
        "base: runs {} all-pass {:.1}% pooled {:.1}% avg {:.0} ms",
        base.runs, base.all_pass_rate, base.pooled_pass_rate, base.avg_duration_ms
    );
    println!(
        "cand: runs {} all-pass {:.1}% pooled {:.1}% avg {:.0} ms",
        cand.runs, cand.all_pass_rate, cand.pooled_pass_rate, cand.avg_duration_ms
    );
    println!(
        "delta: all-pass {:+.1} pp · pooled {:+.1} pp · avg {:+.0} ms",
        cand.all_pass_rate - base.all_pass_rate,
        cand.pooled_pass_rate - base.pooled_pass_rate,
        cand.avg_duration_ms - base.avg_duration_ms
    );
    Ok(())
}

fn read_lines(path: &str) -> Result<Vec<String>, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("Read {}: {}", path, e))?;
    Ok(raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect())
}
