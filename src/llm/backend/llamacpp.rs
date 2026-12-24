//! The llama.cpp backend: /props tells what the model is, its slots and the
//! template's capabilities; the chat endpoint is the OpenAI one.

use crate::json::{self, Value};
use crate::llm::types::*;

use super::{completions, shared};

const PROPS_PATH: &str = "/props";

pub fn read_props(c: &Client, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
    let url = completions::with_model_autoload(&c.base_url, PROPS_PATH, model, false);
    let v = shared::get_json(c, "props", model, &url, cancel)?;
    Ok(props_from_value(&v))
}

pub fn props_from_value(v: &Value) -> Props {
    let mut p = Props::default();
    p.model = v
        .opt_str("model_alias")
        .filter(|s| !s.is_empty())
        .or_else(|| v.opt_str("model_path"))
        .unwrap_or_default();
    p.build = v.opt_str("build_info").unwrap_or_default();
    p.sleeping = v.opt_bool("is_sleeping").unwrap_or(false);
    p.total_slots = v.opt_int("total_slots").unwrap_or(0);
    if let Some(gen) = v.get("default_generation_settings") {
        p.n_ctx = gen.opt_int("n_ctx").unwrap_or(0);
    }
    if p.n_ctx == 0 {
        p.n_ctx = v.opt_int("n_ctx").unwrap_or(0);
    }
    if let Some(c) = v.get("chat_template_caps") {
        if !matches!(c, Value::Null) {
            p.caps = Caps {
                known: true,
                tool_calls: c.opt_bool("supports_tool_calls").unwrap_or(false),
                parallel_tool_calls: c.opt_bool("supports_parallel_tool_calls").unwrap_or(false),
                reasoning_effort: c.opt_bool("supports_reasoning_effort").unwrap_or(false),
                system_role: c.opt_bool("supports_system_role").unwrap_or(false),
                preserve_reasoning: c.opt_bool("supports_preserve_reasoning").unwrap_or(false),
            };
        }
    }
    p
}

pub fn models(c: &Client, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
    // A router answers the OpenAI list; a single-model server is one entry.
    match completions::list_openai_models(c, cancel) {
        Ok(list) if !list.is_empty() => Ok(with_status(list)),
        Ok(_) => {
            let p = read_props(c, "", cancel)?;
            Ok(vec![Model {
                id: p.model.clone(),
                status: "loaded".into(),
                ctx_hint: p.n_ctx,
                ctx_source: if p.n_ctx > 0 {
                    "props".into()
                } else {
                    String::new()
                },
                efforts: efforts_for(&p.caps),
                ..Default::default()
            }])
        }
        Err(_) => {
            let p = read_props(c, "", cancel)?;
            Ok(vec![Model {
                id: p.model.clone(),
                status: "loaded".into(),
                ctx_hint: p.n_ctx,
                ctx_source: if p.n_ctx > 0 {
                    "props".into()
                } else {
                    String::new()
                },
                efforts: efforts_for(&p.caps),
                ..Default::default()
            }])
        }
    }
}

fn with_status(list: Vec<Model>) -> Vec<Model> {
    list.into_iter()
        .map(|mut m| {
            if m.status.is_empty() {
                m.status = "unloaded".into();
            }
            if m.efforts.is_none() {
                m.efforts = Some(vec![
                    EFFORT_AUTO.into(),
                    EFFORT_OFF.into(),
                    EFFORT_LOW.into(),
                    EFFORT_MEDIUM.into(),
                    EFFORT_HIGH.into(),
                    EFFORT_XHIGH.into(),
                ]);
            }
            m
        })
        .collect()
}

fn efforts_for(caps: &Caps) -> Option<Vec<String>> {
    if caps.reasoning_effort {
        return Some(vec![
            EFFORT_AUTO.into(),
            EFFORT_OFF.into(),
            EFFORT_LOW.into(),
            EFFORT_MEDIUM.into(),
            EFFORT_HIGH.into(),
            EFFORT_XHIGH.into(),
        ]);
    }
    Some(vec![
        EFFORT_AUTO.into(),
        EFFORT_OFF.into(),
        EFFORT_LOW.into(),
        EFFORT_MEDIUM.into(),
        EFFORT_HIGH.into(),
        EFFORT_XHIGH.into(),
    ])
}

pub fn detect(c: &Client, cancel: &Cancel) -> Result<Info, ApiError> {
    let v = shared::get_json(c, "detect", "", &format!("{}/props", c.base_url), cancel)?;
    let role = v.str_or("role", "");
    let p = props_from_value(&v);
    if role == "router" {
        return Ok(Info {
            mode: MODE_ROUTER.into(),
            ..Default::default()
        });
    }
    Ok(Info {
        mode: MODE_SINGLE.into(),
        model: p.model,
        n_ctx: p.n_ctx,
    })
}

pub fn prepare(c: &Client, model: &str, cancel: &Cancel) -> Result<Ready, ApiError> {
    prepare_with(c, model, cancel, false)
}

pub fn prepare_with(
    c: &Client,
    model: &str,
    cancel: &Cancel,
    basalt: bool,
) -> Result<Ready, ApiError> {
    let root = format!("{}{}", c.base_url, PROPS_PATH);
    let v = shared::get_json(c, "prepare", "", &root, cancel)?;
    let p = if basalt {
        basalt_props_from_value(&v)
    } else {
        props_from_value(&v)
    };
    if v.str_or("role", "") != "router" {
        return Ok(p.ready("props"));
    }
    if model.is_empty() {
        return Err(ApiError {
            kind: KIND_BAD_REQUEST.into(),
            status: 400,
            message: "No model was named: pick one from the model list".into(),
            body: String::new(),
            op: "prepare".into(),
            retry_after: std::time::Duration::ZERO,
        });
    }
    let autoload = match models(c, cancel) {
        Ok(list) => !list.iter().any(|m| m.id == model && m.status == "loaded"),
        Err(_) => true,
    };
    let url = completions::with_model_autoload(&c.base_url, PROPS_PATH, model, autoload);
    let scoped = shared::get_json(c, "prepare", model, &url, cancel)?;
    let p = if basalt {
        basalt_props_from_value(&scoped)
    } else {
        props_from_value(&scoped)
    };
    Ok(p.ready("props"))
}

pub fn basalt_props_from_value(v: &Value) -> Props {
    let mut p = props_from_value(v);
    if let Some(list) = v
        .get("basalt")
        .and_then(|b| b.get("capabilities"))
        .and_then(|c| c.as_arr())
    {
        let has = |name: &str| list.iter().any(|x| x.str() == Some(name));
        p.features.answer_now = has("answer_now");
        p.features.documents = has("documents");
        p.features.video = has("video");
    }
    p
}

pub fn props(c: &Client, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
    read_props(c, model, cancel)
}

pub fn chat(
    c: &Client,
    req: &ChatRequest,
    cancel: &Cancel,
    on: &mut dyn FnMut(Event),
) -> Result<ResultData, ApiError> {
    completions::do_chat(c, req, &[], true, cancel, on)
        .map_err(|e| mark_overflow(e, shared::llama_overflow))
}

pub fn json_of(v: &Value) -> String {
    json::write_compact(v)
}
