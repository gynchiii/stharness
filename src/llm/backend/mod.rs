//! Each protocol is a backend in its own file; this module is the only table
//! naming them.

use std::sync::Arc;

use crate::llm::types::*;
use crate::llm::Spec;
use crate::Result as CrateResult;

pub mod anthropic;
pub mod basalt;
pub mod chat;
pub mod completions;
pub mod llamacpp;
pub mod responses;
pub mod shared;

/// Every request a backend makes goes through this trait.
pub trait Backend: Send + Sync {
    fn protocol(&self) -> &str;
    fn client(&self) -> &Arc<Client>;
    fn detect(&self, cancel: &Cancel) -> Result<Info, ApiError>;
    fn models(&self, cancel: &Cancel) -> Result<Vec<Model>, ApiError>;
    fn prepare(&self, model: &str, cancel: &Cancel) -> Result<Ready, ApiError>;
    fn props(&self, model: &str, cancel: &Cancel) -> Result<Props, ApiError>;
    fn chat(
        &self,
        req: &ChatRequest,
        cancel: &Cancel,
        on: &mut dyn FnMut(Event),
    ) -> Result<ResultData, ApiError>;
    fn answer_now(&self, model: &str, request_id: &str, cancel: &Cancel)
        -> Result<(), ApiError>;
}

pub fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "llamacpp".into(),
            label: "llama.cpp".into(),
            hint: "A llama.cpp server, one model or a router.".into(),
            sampling: vec![
                "temperature".into(),
                "top_p".into(),
                "top_k".into(),
                "repeat_penalty".into(),
                "seed".into(),
            ],
            order: 10,
            default: true,
        },
        Spec {
            name: "basalt".into(),
            label: "Basalt".into(),
            hint: "A Basalt local inference server.".into(),
            sampling: vec![
                "temperature".into(),
                "top_p".into(),
                "top_k".into(),
                "repeat_penalty".into(),
                "seed".into(),
            ],
            order: 20,
            default: false,
        },
        Spec {
            name: "chat".into(),
            label: "Chat".into(),
            hint: "Any OpenAI-compatible chat completions endpoint.".into(),
            sampling: vec!["temperature".into(), "top_p".into(), "seed".into()],
            order: 30,
            default: false,
        },
        Spec {
            name: "responses".into(),
            label: "Responses".into(),
            hint: "The OpenAI Responses API.".into(),
            sampling: vec!["temperature".into(), "top_p".into()],
            order: 40,
            default: false,
        },
        Spec {
            name: "anthropic".into(),
            label: "Anthropic".into(),
            hint: "The Anthropic Messages API.".into(),
            sampling: vec![],
            order: 50,
            default: false,
        },
    ]
}

/// One backend bound to a client. An unknown protocol answers errors.
pub struct ClientBackend {
    pub c: Arc<Client>,
}

impl ClientBackend {
    pub fn new(c: Arc<Client>) -> ClientBackend {
        ClientBackend { c }
    }
}

fn unknown(c: &Client) -> ApiError {
    ApiError {
        kind: KIND_BAD_REQUEST.into(),
        status: 0,
        message: format!(
            "Protocol \"{}\" is not {}: pick another in the agent settings",
            c.protocol,
            crate::llm::protocol_names()
        ),
        body: String::new(),
        op: "detect".into(),
        retry_after: std::time::Duration::ZERO,
    }
}

impl Backend for ClientBackend {
    fn protocol(&self) -> &str {
        &self.c.protocol
    }
    fn client(&self) -> &Arc<Client> {
        &self.c
    }
    fn detect(&self, cancel: &Cancel) -> Result<Info, ApiError> {
        match self.c.protocol.as_str() {
            "llamacpp" => llamacpp::detect(&self.c, cancel),
            "basalt" => basalt::detect(&self.c, cancel),
            "chat" => chat::detect(&self.c, cancel),
            "responses" => responses::detect(&self.c, cancel),
            "anthropic" => anthropic::detect(&self.c, cancel),
            _ => Err(unknown(&self.c)),
        }
    }
    fn models(&self, cancel: &Cancel) -> Result<Vec<Model>, ApiError> {
        match self.c.protocol.as_str() {
            "llamacpp" | "basalt" => llamacpp::models(&self.c, cancel),
            "chat" | "responses" => chat::models(&self.c, cancel),
            "anthropic" => anthropic::models(&self.c, cancel),
            _ => Err(unknown(&self.c)),
        }
    }
    fn prepare(&self, model: &str, cancel: &Cancel) -> Result<Ready, ApiError> {
        match self.c.protocol.as_str() {
            "llamacpp" => llamacpp::prepare(&self.c, model, cancel),
            "basalt" => basalt::prepare(&self.c, model, cancel),
            "chat" => chat::prepare(&self.c, model, cancel),
            "responses" => responses::prepare(&self.c, model, cancel),
            "anthropic" => anthropic::prepare(&self.c, model, cancel),
            _ => Err(unknown(&self.c)),
        }
    }
    fn props(&self, model: &str, cancel: &Cancel) -> Result<Props, ApiError> {
        match self.c.protocol.as_str() {
            "llamacpp" => llamacpp::props(&self.c, model, cancel),
            "basalt" => basalt::props(&self.c, model, cancel),
            "chat" | "responses" => chat::props(&self.c, model, cancel),
            "anthropic" => anthropic::props(&self.c, model, cancel),
            _ => Err(unknown(&self.c)),
        }
    }
    fn chat(
        &self,
        req: &ChatRequest,
        cancel: &Cancel,
        on: &mut dyn FnMut(Event),
    ) -> Result<ResultData, ApiError> {
        match self.c.protocol.as_str() {
            "llamacpp" => llamacpp::chat(&self.c, req, cancel, on),
            "basalt" => basalt::chat(&self.c, req, cancel, on),
            "chat" => chat::chat(&self.c, req, cancel, on),
            "responses" => responses::chat(&self.c, req, cancel, on),
            "anthropic" => anthropic::chat(&self.c, req, cancel, on),
            _ => Err(unknown(&self.c)),
        }
    }
    fn answer_now(&self, model: &str, request_id: &str, cancel: &Cancel) -> Result<(), ApiError> {
        match self.c.protocol.as_str() {
            "basalt" => basalt::answer_now(&self.c, model, request_id, cancel),
            _ => Ok(()),
        }
    }
}

/// Build the backend a client speaks. A new client is made every call so the
/// registry stays a pure function of the protocol name.
pub fn make(c: Arc<Client>) -> Arc<dyn Backend> {
    Arc::new(ClientBackend::new(c))
}

/// Registry helper for config: valid protocol name.
pub fn valid(name: &str) -> bool {
    specs().iter().any(|s| s.name == name)
}

#[allow(dead_code)]
fn unused() -> CrateResult<()> {
    Ok(())
}
