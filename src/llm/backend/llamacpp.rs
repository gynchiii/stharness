//! The llama.cpp backend: /props tells what the model is, its slots and the
//! template's capabilities; the chat endpoint is the OpenAI one.

use crate::json::{self, Value};
use crate::llm::types::*;

use super::{completions, shared};

const PROPS_PATH: &str = "/props";

pub fn read_props(c: &Client, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
    let url = completions::with_model(&c.base_url, PROPS_PATH, model);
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
    let template = v.opt_str("chat_template").unwrap_or_default();
    let mut caps = Caps::known_default();
    caps.reasoning_effort = template.contains("reasoning_effort");
    caps.preserve_reasoning =
        template.contains("reasoning_content") || template.contains("keep_reasoning");
    p.caps = caps;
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
    let p = read_props(c, model, cancel)?;
    Ok(p.ready("props"))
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
}

pub fn json_of(v: &Value) -> String {
    json::write_compact(v)
}
