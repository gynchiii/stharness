//! Every string sent to a model lives here as markdown, embedded by name so
//! a missing file fails the build rather than a turn.

use crate::template::{Context, Template};

macro_rules! prompt_file {
    ($name:literal) => {
        include_str!(concat!("prompts/", $name))
    };
}

pub const DATE_CHANGE: &str = prompt_file!("date_change.md");
pub const SESSION_CONTEXT: &str = prompt_file!("session_context.md");
pub const SYSTEM: &str = prompt_file!("system.md");
pub const SYSTEM_EXECUTE: &str = prompt_file!("system_execute.md");
pub const MODE_PLAN: &str = prompt_file!("mode_plan.md");
pub const MODE_EXECUTE: &str = prompt_file!("mode_execute.md");
pub const PLAN: &str = prompt_file!("plan.md");
pub const PLAN_APPROVED: &str = prompt_file!("plan_approved.md");
pub const PLAN_CARRIED: &str = prompt_file!("plan_carried.md");
pub const PLAN_CONTINUE: &str = prompt_file!("plan_continue.md");
pub const COMPACT: &str = prompt_file!("compact.md");
pub const COMPACTION: &str = prompt_file!("compaction.md");
pub const MESSAGE: &str = prompt_file!("message.md");
pub const DENIAL: &str = prompt_file!("denial.md");
pub const TODO_NOTE: &str = prompt_file!("todo_note.md");
pub const REPEAT: &str = prompt_file!("repeat.md");
pub const REREAD: &str = prompt_file!("reread.md");
pub const SUBAGENT_RESULT: &str = prompt_file!("subagent_result.md");
pub const ATTACHMENT: &str = prompt_file!("attachment.md");
pub const NOT_SENT: &str = prompt_file!("not_sent.md");
pub const BASH_MOVED: &str = prompt_file!("bash_moved.md");
pub const BASH_STARTED: &str = prompt_file!("bash_started.md");
pub const BUDGET_SPENT: &str = prompt_file!("budget_spent.md");
pub const NOT_RUN: &str = prompt_file!("not_run.md");
pub const OUTCOME_UNKNOWN: &str = prompt_file!("outcome_unknown.md");
pub const COMMIT_MESSAGE: &str = prompt_file!("commit_message.md");
pub const TITLE: &str = prompt_file!("title.md");
pub const TOOL_READ: &str = prompt_file!("tool_read.md");
pub const TOOL_READ_IMAGE: &str = prompt_file!("tool_read_image.md");
pub const TOOL_GREP: &str = prompt_file!("tool_grep.md");
pub const TOOL_WEB_SEARCH: &str = prompt_file!("tool_web_search.md");
pub const TOOL_WEB_FETCH: &str = prompt_file!("tool_web_fetch.md");
pub const TOOL_WRITE: &str = prompt_file!("tool_write.md");
pub const TOOL_EDIT: &str = prompt_file!("tool_edit.md");
pub const TOOL_BASH: &str = prompt_file!("tool_bash.md");
pub const TOOL_PROCESSES: &str = prompt_file!("tool_processes.md");
pub const TOOL_REMEMBER: &str = prompt_file!("tool_remember.md");
pub const TOOL_SCHEDULE: &str = prompt_file!("tool_schedule.md");
pub const TOOL_TODO_WRITE: &str = prompt_file!("tool_todo_write.md");
pub const TOOL_ASK_USER_QUESTION: &str = prompt_file!("tool_ask_user_question.md");
pub const TOOL_SUBAGENT: &str = prompt_file!("tool_subagent.md");
pub const TOOL_SEND_MESSAGE: &str = prompt_file!("tool_send_message.md");
pub const TOOL_EXIT_PLAN_MODE: &str = prompt_file!("tool_exit_plan_mode.md");
pub const TOOL_WRITE_PLAN: &str = prompt_file!("tool_write_plan.md");

fn trim_end_ws(s: &str) -> String {
    s.trim_end_matches([' ', '\t', '\r', '\n']).to_string()
}

fn render(name: &str, src: &str, ctx: &Context) -> String {
    match Template::parse(src) {
        Ok(t) => t.render(ctx),
        Err(e) => panic!("prompts: render {}: {}", name, e),
    }
}

#[derive(Debug, Clone, Default)]
pub struct AgentBrief {
    pub name: String,
    pub role: String,
    pub slots: i64,
}

#[derive(Debug, Clone, Default)]
pub struct SystemVars {
    pub project: String,
    pub os: String,
    pub date: String,
    pub can_ask: bool,
    pub can_message: bool,
    pub can_search: bool,
    pub agents: Vec<AgentBrief>,
    pub subagent_wait: bool,
    pub launcher: String,
    pub instructions: String,
    pub memory: Vec<String>,
    pub global_rules: String,
    pub global_rules_path: String,
    pub rules: String,
    pub rules_name: String,
    pub tools: Vec<String>,
    pub not_all_tools: bool,
    pub mcp_servers: Vec<String>,
}

pub fn date_change(date: &str) -> String {
    trim_end_ws(&render(
        "date_change",
        DATE_CHANGE,
        &Context::new().s("Date", date),
    ))
}

#[derive(Debug, Clone, Default)]
pub struct SessionContextVars {
    pub project: String,
    pub rules: String,
    pub rules_name: String,
    pub memory: Vec<String>,
}

/// Per-project context placed at the start of the first user message so the
/// system prompt and tool schemas stay byte-identical across projects and keep
/// the model server's KV prefix cache warm.
pub fn session_context(v: &SessionContextVars) -> String {
    let rules = v.rules.trim();
    let ctx = Context::new()
        .s("Project", &v.project)
        .s("Rules", rules)
        .s("RulesName", &v.rules_name)
        .list("Memory", v.memory.clone());
    render("session_context", SESSION_CONTEXT, &ctx)
        .trim()
        .to_string()
}

/// The shared head around the body. Plan rules arrive in the message sent in
/// plan mode, so this is the same in every mode.
pub fn system(v: &SystemVars) -> String {
    let global_rules = v.global_rules.trim().to_string();
    let rules = v.rules.trim().to_string();
    let body_ctx = sys_ctx(v, &global_rules, &rules);
    let body = trim_end_ws(&render("system_execute", SYSTEM_EXECUTE, &body_ctx));
    let mut head = body_ctx
        .s("ToolsLine", v.tools.join(", "))
        .s("MCPLine", v.mcp_servers.join(", "))
        .s("Body", &body);
    head = head.b("CanAsk", v.can_ask).b("CanMessage", v.can_message);
    let rendered = render("system", SYSTEM, &head);
    trim_end_ws(&rendered)
}

fn sys_ctx(v: &SystemVars, global_rules: &str, rules: &str) -> Context {
    let briefs: Vec<(String, String, usize)> = v
        .agents
        .iter()
        .map(|a| (a.name.clone(), a.role.clone(), a.slots.max(0) as usize))
        .collect();
    let mut ctx = Context::new()
        .s("Project", &v.project)
        .s("OS", &v.os)
        .s("Date", &v.date)
        .b("CanAsk", v.can_ask)
        .b("CanMessage", v.can_message)
        .b("CanSearch", v.can_search)
        .rows("Agents", briefs)
        .b("SubagentWait", v.subagent_wait)
        .s("Launcher", &v.launcher)
        .s("Instructions", &v.instructions)
        .list("Memory", v.memory.clone())
        .s("GlobalRules", global_rules)
        .s("GlobalRulesPath", &v.global_rules_path)
        .s("Rules", rules)
        .s("RulesName", &v.rules_name)
        .list("Tools", v.tools.clone())
        .b("NotAllTools", v.not_all_tools);
    let _ = &mut ctx;
    ctx
}

#[derive(Debug, Clone, Default)]
pub struct PlanVars {
    pub title: String,
    pub goal: String,
    pub code: Vec<String>,
    pub tests: Vec<String>,
    pub validation: Vec<String>,
    pub migration: String,
    pub risks: Vec<String>,
    pub steps: Vec<String>,
    pub execution: Vec<String>,
    pub open: Vec<String>,
    pub preview: String,
}

pub fn plan(v: &PlanVars) -> String {
    let ctx = Context::new()
        .s("Title", &v.title)
        .s("Goal", &v.goal)
        .list("Code", v.code.clone())
        .list("Tests", v.tests.clone())
        .list("Validation", v.validation.clone())
        .s("Migration", &v.migration)
        .list("Risks", v.risks.clone())
        .list("Steps", v.steps.clone())
        .list("Execution", v.execution.clone())
        .list("Open", v.open.clone())
        .s("Preview", &v.preview);
    trim_end_ws(&render("plan", PLAN, &ctx))
}

pub fn plan_continue(left: i64, total: i64, next: &str) -> String {
    let ctx = Context::new()
        .n("Left", left)
        .n("Total", total)
        .s("Next", next);
    trim_end_ws(&render("plan_continue", PLAN_CONTINUE, &ctx))
}

pub fn plan_approved(title: &str, plan_text: &str, execution: bool) -> String {
    let ctx = Context::new()
        .s("Title", title)
        .s("Plan", plan_text)
        .b("Execution", execution);
    trim_end_ws(&render("plan_approved", PLAN_APPROVED, &ctx))
}

pub fn plan_carried(plan_text: &str) -> String {
    trim_end_ws(&render(
        "plan_carried",
        PLAN_CARRIED,
        &Context::new().s("Plan", plan_text),
    ))
}

pub fn mode_plan(can_ask: bool, question: bool, can_search: bool, slots: usize) -> String {
    let ctx = Context::new()
        .b("CanAsk", can_ask)
        .b("Question", question)
        .b("CanSearch", can_search)
        .n("Slots", slots as i64)
        .n("Last", slots.saturating_sub(1) as i64);
    trim_end_ws(&render("mode_plan", MODE_PLAN, &ctx))
}

pub fn mode_execute() -> String {
    trim_end_ws(prompt_file!("mode_execute.md"))
}

pub fn compact(kept: bool) -> String {
    trim_end_ws(&render("compact", COMPACT, &Context::new().b("Kept", kept)))
}

#[derive(Debug, Clone, Default)]
pub struct CompactionVars {
    pub summary: String,
    pub todos: String,
    pub carry: String,
    pub last_user: String,
    pub kept: bool,
}

pub fn compaction(v: &CompactionVars) -> String {
    let ctx = Context::new()
        .s("Summary", &v.summary)
        .s("Todos", &v.todos)
        .s("Carry", &v.carry)
        .s("LastUser", &v.last_user)
        .b("Kept", v.kept);
    render("compaction", COMPACTION, &ctx)
}

pub fn message(from: &str, session: &str, text: &str) -> String {
    let ctx = Context::new()
        .s("From", from)
        .s("Session", session)
        .s("Text", text);
    trim_end_ws(&render("message", MESSAGE, &ctx))
}

pub fn denial(reason: &str) -> String {
    let ctx = Context::new().s("Reason", reason.trim());
    trim_end_ws(&render("denial", DENIAL, &ctx))
}

pub fn todo_note(next: &str) -> String {
    trim_end_ws(&render(
        "todo_note",
        TODO_NOTE,
        &Context::new().s("Next", next),
    ))
}

pub fn repeat(tool: &str, count: i64, firm: bool) -> String {
    let ctx = Context::new()
        .s("Tool", tool)
        .n("Count", count)
        .b("Firm", firm);
    trim_end_ws(&render("repeat", REPEAT, &ctx))
}

pub fn reread(path: &str, count: i64) -> String {
    let ctx = Context::new().s("Path", path).n("Count", count);
    trim_end_ws(&render("reread", REREAD, &ctx))
}

pub fn subagent_result(agent: &str, text: &str) -> String {
    let ctx = Context::new().s("Agent", agent).s("Text", text);
    trim_end_ws(&render("subagent_result", SUBAGENT_RESULT, &ctx))
}

pub fn attachment(path: &str, content: &str) -> String {
    let ctx = Context::new().s("Path", path).s("Content", content);
    render("attachment", ATTACHMENT, &ctx)
}

pub fn not_sent(name: &str, reason: &str) -> String {
    let ctx = Context::new().s("Name", name).s("Reason", reason);
    render("not_sent", NOT_SENT, &ctx)
}

pub fn bash_moved(why: &str, id: &str, pid: i64, output: &str) -> String {
    let ctx = Context::new()
        .s("Why", why)
        .s("ID", id)
        .n("PID", pid)
        .s("Output", output);
    render("bash_moved", BASH_MOVED, &ctx)
}

pub fn bash_started(id: &str, pid: i64, spill: &str) -> String {
    let ctx = Context::new().s("ID", id).n("PID", pid).s("Spill", spill);
    trim_end_ws(&render("bash_started", BASH_STARTED, &ctx))
}

pub fn commit_message(diff: &str, recent: &[String], cut: bool) -> String {
    let ctx = Context::new()
        .s("Diff", diff)
        .list("Recent", recent.to_vec())
        .b("Cut", cut);
    render("commit_message", COMMIT_MESSAGE, &ctx)
}

pub fn title(text: &str) -> String {
    render("title", TITLE, &Context::new().s("Text", text))
}

pub fn budget_spent() -> String {
    trim_end_ws(BUDGET_SPENT)
}
pub fn not_run() -> String {
    trim_end_ws(NOT_RUN)
}
pub fn outcome_unknown() -> String {
    trim_end_ws(OUTCOME_UNKNOWN)
}
pub fn tool_read() -> String {
    trim_end_ws(TOOL_READ)
}
pub fn tool_read_image() -> String {
    trim_end_ws(TOOL_READ_IMAGE)
}
pub fn tool_grep() -> String {
    trim_end_ws(TOOL_GREP)
}
pub fn tool_web_search() -> String {
    trim_end_ws(TOOL_WEB_SEARCH)
}
pub fn tool_web_fetch() -> String {
    trim_end_ws(TOOL_WEB_FETCH)
}
pub fn tool_write() -> String {
    trim_end_ws(TOOL_WRITE)
}
pub fn tool_edit() -> String {
    trim_end_ws(TOOL_EDIT)
}
pub fn tool_bash() -> String {
    trim_end_ws(TOOL_BASH)
}
pub fn tool_processes() -> String {
    trim_end_ws(TOOL_PROCESSES)
}
pub fn tool_remember() -> String {
    trim_end_ws(TOOL_REMEMBER)
}
pub fn tool_schedule() -> String {
    trim_end_ws(TOOL_SCHEDULE)
}
pub fn tool_todo_write() -> String {
    trim_end_ws(TOOL_TODO_WRITE)
}
pub fn tool_ask_user_question() -> String {
    trim_end_ws(TOOL_ASK_USER_QUESTION)
}
pub fn tool_subagent() -> String {
    trim_end_ws(TOOL_SUBAGENT)
}
pub fn tool_send_message() -> String {
    trim_end_ws(TOOL_SEND_MESSAGE)
}
pub fn tool_exit_plan_mode() -> String {
    trim_end_ws(TOOL_EXIT_PLAN_MODE)
}
pub fn tool_write_plan() -> String {
    trim_end_ws(TOOL_WRITE_PLAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_is_embedded_and_non_empty() {
        let all = [
            DATE_CHANGE,
            SESSION_CONTEXT,
            SYSTEM,
            SYSTEM_EXECUTE,
            MODE_PLAN,
            MODE_EXECUTE,
            PLAN,
            PLAN_APPROVED,
            PLAN_CARRIED,
            PLAN_CONTINUE,
            COMPACT,
            COMPACTION,
            MESSAGE,
            DENIAL,
            TODO_NOTE,
            REPEAT,
            REREAD,
            SUBAGENT_RESULT,
            ATTACHMENT,
            NOT_SENT,
            BASH_MOVED,
            BASH_STARTED,
            BUDGET_SPENT,
            NOT_RUN,
            OUTCOME_UNKNOWN,
            COMMIT_MESSAGE,
            TITLE,
            TOOL_READ,
            TOOL_READ_IMAGE,
            TOOL_GREP,
            TOOL_WEB_SEARCH,
            TOOL_WEB_FETCH,
            TOOL_WRITE,
            TOOL_EDIT,
            TOOL_BASH,
            TOOL_PROCESSES,
            TOOL_REMEMBER,
            TOOL_SCHEDULE,
            TOOL_TODO_WRITE,
            TOOL_ASK_USER_QUESTION,
            TOOL_SUBAGENT,
            TOOL_SEND_MESSAGE,
            TOOL_EXIT_PLAN_MODE,
            TOOL_WRITE_PLAN,
        ];
        for text in all {
            assert!(!text.trim().is_empty());
        }
    }

    #[test]
    fn system_substitutes_fields_and_embeds_instructions() {
        let v = SystemVars {
            project: "/tmp/proj".into(),
            os: "darwin".into(),
            date: "2026-12-20".into(),
            can_ask: true,
            can_message: true,
            can_search: true,
            launcher: String::new(),
            instructions: "Keep {{.X}} literal and win".into(),
            rules: "Rule one".into(),
            rules_name: "AGENTS.md".into(),
            global_rules: "Global rule".into(),
            global_rules_path: "~/.stharness/AGENTS.md".into(),
            memory: vec!["note".into()],
            tools: vec!["read".into(), "write".into(), "bash".into()],
            ..Default::default()
        };
        let out = system(&v);
        assert!(out.contains("/tmp/proj"));
        assert!(out.contains("2026-12-20"));
        assert!(out.contains("Keep {{.X}} literal and win"));
        let mut w = v.clone();
        w.instructions = String::new();
        let ctx = sys_ctx(
            &w,
            &w.global_rules.trim().to_string(),
            &w.rules.trim().to_string(),
        );
        assert_eq!(
            render("system_execute", SYSTEM_EXECUTE, &ctx),
            render("system_execute", SYSTEM_EXECUTE, &ctx)
        );
    }

    #[test]
    fn denial_names_the_reason() {
        let out = denial("too risky");
        assert!(out.contains("too risky"));
        assert!(denial("").contains("denied by user"));
    }

    #[test]
    fn title_carries_the_message() {
        assert!(title("Fix the login bug").contains("Fix the login bug"));
    }

    #[test]
    fn mode_plan_names_tools_by_availability() {
        let out = mode_plan(true, false, true, 3);
        assert!(out.contains("Agents 1 to 2"));
        assert!(out.contains("Use web_search"));
        assert!(!out.contains("- Use ask_user_question"));
        let plain = mode_plan(false, false, false, 1);
        assert!(plain.contains("Report the plan as your result"));
        assert!(plain.contains("No other agent is available"));
    }

    #[test]
    fn session_context_carries_project_rules_and_memory() {
        let out = session_context(&SessionContextVars {
            project: "/tmp/alpha".into(),
            rules: "Always run tests.".into(),
            rules_name: "AGENTS.md".into(),
            memory: vec!["prefer small diffs".into()],
        });
        assert!(out.contains("Working directory: /tmp/alpha."));
        assert!(out.contains("Always run tests."));
        assert!(out.contains("- prefer small diffs"));

        let base = system(&SystemVars {
            os: "macos".into(),
            date: "2026-12-22".into(),
            tools: vec!["read".into(), "edit".into()],
            ..Default::default()
        });
        assert!(base.starts_with("You are a coding agent on macos. Today's date is 2026-12-22."));
    }
}
