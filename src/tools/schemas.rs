//! Tool schemas: the JSON structure stays here, the prose comes from prompts.

use crate::json::{self, obj, s, Value};
use crate::llm::types::ToolDef;
use crate::prompts;

fn params(properties: Vec<(&str, Value)>, required: Vec<&str>) -> Value {
    obj(vec![
        ("type", s("object")),
        ("properties", obj(properties)),
        (
            "required",
            Value::Arr(required.into_iter().map(|r| s(r)).collect()),
        ),
    ])
}

fn str_prop(desc: &str) -> Value {
    obj(vec![("type", s("string")), ("description", s(desc))])
}

fn int_prop(desc: &str) -> Value {
    obj(vec![("type", s("integer")), ("description", s(desc))])
}

fn bool_prop(desc: &str) -> Value {
    obj(vec![("type", s("boolean")), ("description", s(desc))])
}

/// The schemas of the tools named, in order, paired with their descriptions.
pub fn tool_defs(tools: &[String]) -> Vec<ToolDef> {
    let mut out = Vec::new();
    for name in tools {
        if let Some(def) = one(name) {
            out.push(def);
        }
    }
    out
}

fn one(name: &str) -> Option<ToolDef> {
    let (desc, parameters) = match name {
        "read" => (
            prompts::tool_read(),
            params(
                vec![
                    ("path", str_prop("File path, relative to the project root")),
                    ("offset", int_prop("First line to read, 1-based")),
                    ("limit", int_prop("How many lines to read")),
                ],
                vec!["path"],
            ),
        ),
        "grep" => (
            prompts::tool_grep(),
            params(
                vec![
                    ("text", str_prop("Text or regex to search inside files")),
                    ("name", str_prop("Filename glob, e.g. *.rs")),
                    (
                        "path",
                        str_prop("Folder or file to search, default project root"),
                    ),
                    (
                        "limit",
                        int_prop("Maximum matching lines or files to return, default 100"),
                    ),
                ],
                vec![],
            ),
        ),
        "write" => (
            prompts::tool_write(),
            params(
                vec![
                    ("path", str_prop("Relative file path")),
                    ("content", str_prop("Full file content")),
                ],
                vec!["path", "content"],
            ),
        ),
        "edit" => (
            prompts::tool_edit(),
            params(
                vec![
                    ("path", str_prop("Relative file path")),
                    (
                        "edits",
                        obj(vec![
                            ("type", s("array")),
                            ("description", s("Ordered replacements")),
                            (
                                "items",
                                params(
                                    vec![
                                        ("old_string", str_prop("Exact text to replace")),
                                        ("new_string", str_prop("Replacement text")),
                                        ("replace_all", bool_prop("Replace every occurrence")),
                                    ],
                                    vec!["old_string", "new_string"],
                                ),
                            ),
                        ]),
                    ),
                ],
                vec!["path", "edits"],
            ),
        ),
        "bash" => (
            prompts::tool_bash(),
            params(
                vec![
                    ("command", str_prop("Shell command to run")),
                    ("description", str_prop("Short command summary")),
                    ("timeout_s", int_prop("Timeout in seconds")),
                    ("background", bool_prop("Run in the background")),
                ],
                vec!["command"],
            ),
        ),
        "web_search" => (
            prompts::tool_web_search(),
            params(
                vec![
                    ("query", str_prop("What to look for")),
                    ("hits", int_prop("How many results to ask for")),
                    (
                        "full",
                        bool_prop("Ask for whole pages rather than excerpts"),
                    ),
                    ("since", str_prop("Oldest allowed date, YYYY-MM-DD")),
                ],
                vec!["query"],
            ),
        ),
        "web_fetch" => (
            prompts::tool_web_fetch(),
            params(
                vec![
                    ("url", str_prop("The page address")),
                    ("chars", int_prop("Character budget for the text")),
                    ("render", bool_prop("Render with the browser bridge")),
                ],
                vec!["url"],
            ),
        ),
        "read_image" => (
            prompts::tool_read_image(),
            params(vec![("path", str_prop("Image file path"))], vec!["path"]),
        ),
        "processes" => (prompts::tool_processes(), params(vec![], vec![])),
        "remember" => (
            prompts::tool_remember(),
            params(vec![("note", str_prop("One line to save"))], vec!["note"]),
        ),
        "schedule" => (
            prompts::tool_schedule(),
            params(
                vec![
                    ("name", str_prop("Routine name")),
                    ("prompt", str_prop("Prompt to run")),
                    ("repeat", str_prop("once, daily, weekdays or weekly")),
                    ("time", str_prop("HH:MM")),
                    ("day", str_prop("Weekday for weekly")),
                    ("date", str_prop("Date for once, YYYY-MM-DD")),
                ],
                vec!["name", "prompt", "repeat", "time"],
            ),
        ),
        "todo_write" => (
            prompts::tool_todo_write(),
            params(
                vec![(
                    "todos",
                    obj(vec![
                        ("type", s("array")),
                        (
                            "items",
                            obj(vec![
                                ("type", s("object")),
                                (
                                    "properties",
                                    obj(vec![
                                        ("content", str_prop("Step text")),
                                        ("status", str_prop("pending, in_progress or completed")),
                                    ]),
                                ),
                                ("required", json::arr(vec![s("content"), s("status")])),
                            ]),
                        ),
                    ]),
                )],
                vec!["todos"],
            ),
        ),
        "ask_user_question" => (
            prompts::tool_ask_user_question(),
            params(
                vec![
                    ("question", str_prop("The question to ask")),
                    (
                        "options",
                        obj(vec![("type", s("array")), ("items", str_prop("An option"))]),
                    ),
                ],
                vec!["question"],
            ),
        ),
        "subagent" => (
            prompts::tool_subagent(),
            params(
                vec![
                    ("agent", str_prop("Which agent to run")),
                    ("task", str_prop("What it should do")),
                    ("wait", bool_prop("Wait for the result")),
                ],
                vec!["agent", "task"],
            ),
        ),
        "send_message" => (
            prompts::tool_send_message(),
            params(
                vec![
                    ("to", str_prop("The session handle to message")),
                    ("text", str_prop("The message text")),
                ],
                vec!["to", "text"],
            ),
        ),
        "exit_plan_mode" => (prompts::tool_exit_plan_mode(), params(vec![], vec![])),
        "write_plan" => (
            prompts::tool_write_plan(),
            params(
                vec![
                    ("title", str_prop("Plan title")),
                    ("goal", str_prop("The goal and approach")),
                    (
                        "code",
                        obj(vec![("type", s("array")), ("items", str_prop("A change"))]),
                    ),
                    (
                        "tests",
                        obj(vec![("type", s("array")), ("items", str_prop("A test"))]),
                    ),
                    (
                        "steps",
                        obj(vec![("type", s("array")), ("items", str_prop("A step"))]),
                    ),
                    (
                        "validation",
                        obj(vec![("type", s("array")), ("items", str_prop("A command"))]),
                    ),
                    ("migration", str_prop("Migration")),
                    (
                        "risks",
                        obj(vec![("type", s("array")), ("items", str_prop("A risk"))]),
                    ),
                    (
                        "execution",
                        obj(vec![
                            ("type", s("array")),
                            ("items", str_prop("An agent entry")),
                        ]),
                    ),
                    (
                        "open",
                        obj(vec![
                            ("type", s("array")),
                            ("items", str_prop("An open question")),
                        ]),
                    ),
                    ("preview", str_prop("Optional HTML preview")),
                ],
                vec!["title", "goal"],
            ),
        ),
        _ => return None,
    };
    Some(ToolDef {
        name: name.to_string(),
        description: desc,
        parameters,
    })
}

/// Every tool name the harness knows, in the order it offers them.
pub const ALL_TOOLS: &[&str] = &[
    "read",
    "grep",
    "write",
    "edit",
    "bash",
    "web_search",
    "web_fetch",
    "read_image",
    "todo_write",
    "ask_user_question",
    "subagent",
    "send_message",
    "remember",
    "schedule",
    "processes",
    "write_plan",
    "exit_plan_mode",
];
