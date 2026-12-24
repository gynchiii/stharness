//! The OpenAI-compatible chat backend: one model list and one chat endpoint.

use crate::llm::types::*;

use super::{completions, shared};

pub fn models(c: &Client, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
    completions::list_openai_models(c, cancel)
}

pub fn detect(c: &Client, cancel: &Cancel) -> Result<Info, ApiError> {
    let models = models(c, cancel)?;
    let mut info = Info {
        mode: MODE_LIST.into(),
        ..Default::default()
    };
    if models.len() == 1 {
        info.model = models[0].id.clone();
        info.n_ctx = models[0].ctx_hint;
    }
    Ok(info)
}

pub fn prepare(c: &Client, model: &str, cancel: &Cancel) -> Result<Ready, ApiError> {
    let models = models(c, cancel)?;
    match models.iter().find(|m| m.id == model) {
        Some(m) => Ok(Ready {
            n_ctx: m.ctx_hint,
            source: if m.ctx_hint > 0 {
                m.ctx_source.clone()
            } else {
                String::new()
            },
            caps: Caps::default(),
            features: Features::default(),
        }),
        None => Err(not_found(c, model)),
    }
}

pub fn props(_c: &Client, _model: &str, _cancel: &Cancel) -> Result<Props, ApiError> {
    Ok(Props::default())
}

pub fn not_found(c: &Client, model: &str) -> ApiError {
    ApiError {
        kind: KIND_NOT_FOUND.into(),
        status: 404,
        message: format!(
            "Model \"{}\" is not on {}: pick another from the model list",
            model, c.base_url
        ),
        body: String::new(),
        op: "models".into(),
        retry_after: std::time::Duration::ZERO,
    }
}

pub fn chat(
    c: &Client,
    req: &ChatRequest,
    cancel: &Cancel,
    on: &mut dyn FnMut(Event),
) -> Result<ResultData, ApiError> {
    completions::do_chat(c, req, &[], false, cancel, on).map_err(|e| {
        mark_overflow(e, |b| {
            shared::openai_overflow(b) || shared::llama_overflow(b)
        })
    })
}
