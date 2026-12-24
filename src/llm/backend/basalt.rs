//! Basalt: llama.cpp's protocol plus the session and request headers and
//! answer-now, and the features Basalt adds to /props.

use crate::llm::types::*;

use super::{llamacpp, shared};

const ANSWER_NOW_PATH: &str = "/v1/answer_now";
const HEADER_SESSION: &str = "X-Session-Id";
const HEADER_REQUEST_ID: &str = "X-Client-Request-Id";

pub fn props(c: &Client, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
    let url = super::completions::with_model_autoload(&c.base_url, "/props", model, false);
    let v = shared::get_json(c, "props", model, &url, cancel)?;
    Ok(llamacpp::basalt_props_from_value(&v))
}

pub fn detect(c: &Client, cancel: &Cancel) -> Result<Info, ApiError> {
    let v = shared::get_json(c, "detect", "", &format!("{}/props", c.base_url), cancel)?;
    let role = v.str_or("role", "");
    let p = llamacpp::props_from_value(&v);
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

pub fn models(c: &Client, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
    llamacpp::models(c, cancel)
}

pub fn prepare(c: &Client, model: &str, cancel: &Cancel) -> Result<Ready, ApiError> {
    llamacpp::prepare_with(c, model, cancel, true)
}

pub fn chat(
    c: &Client,
    req: &ChatRequest,
    cancel: &Cancel,
    on: &mut dyn FnMut(Event),
) -> Result<ResultData, ApiError> {
    let mut extra: Vec<(&str, &str)> = Vec::new();
    if !req.session.is_empty() {
        extra.push((HEADER_SESSION, &req.session));
    }
    if !req.request_id.is_empty() {
        extra.push((HEADER_REQUEST_ID, &req.request_id));
    }
    super::completions::do_chat(c, req, &extra, true, cancel, on).map_err(|e| {
        mark_overflow(e, |b| {
            shared::llama_overflow(b) || shared::openai_overflow(b)
        })
    })
}

pub fn answer_now(
    c: &Client,
    model: &str,
    request_id: &str,
    cancel: &Cancel,
) -> Result<(), ApiError> {
    if request_id.is_empty() {
        return Ok(());
    }
    let body = format!("{{\"request_id\":\"{}\"}}", request_id);
    let url = format!("{}{}", c.base_url, ANSWER_NOW_PATH);
    let (status, _, text) =
        shared::post_json(c, "answer_now", model, &url, &body, &[], c.idle, cancel)?;
    if !(200..300).contains(&status) {
        return Err(classify(
            "answer_now",
            &c.base_url,
            model,
            status,
            &text,
            None,
        ));
    }
    Ok(())
}
