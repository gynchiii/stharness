//! Search provider layer: one interface and one account per provider. The
//! provider is named in configuration and never detected.

use crate::Result as CrateResult;

pub mod exa;
pub mod searxng;

pub const NAME_EXA: &str = "exa";
pub const NAME_SEARXNG: &str = "searxng";
pub const NAMES: &[&str] = &[NAME_EXA, NAME_SEARXNG];

pub const MODE_EXCERPTS: &str = "excerpts";
pub const MODE_FULL: &str = "full";

pub fn requires_key(name: &str) -> bool {
    name == NAME_EXA
}

pub fn valid_name(name: &str) -> bool {
    NAMES.contains(&name)
}

pub fn default_url(name: &str) -> String {
    match name {
        NAME_EXA => "https://api.exa.ai".to_string(),
        NAME_SEARXNG => "http://127.0.0.1:8080".to_string(),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub text: String,
    pub hits: usize,
    pub full: bool,
    pub chars: usize,
    pub since: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub body: String,
    pub published: String,
}

#[derive(Debug, Clone, Default)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub mode: String,
    pub chars: usize,
    pub dropped: usize,
}

pub trait Provider: Send + Sync {
    fn name(&self) -> String;
    fn search(&self, q: &Query, cancel: &std::sync::atomic::AtomicBool) -> CrateResult<Results>;
    fn check(&self, cancel: &std::sync::atomic::AtomicBool) -> CrateResult<()>;
}

/// Builds the provider a configuration names. Key and URL come from its
/// account. Zero timeout falls back to the default.
pub fn build(
    name: &str,
    url: &str,
    key: &str,
    timeout: std::time::Duration,
) -> Option<Box<dyn Provider>> {
    let base = if url.trim().is_empty() {
        default_url(name)
    } else {
        url.trim_end_matches('/').to_string()
    };
    match name {
        NAME_EXA => Some(Box::new(crate::search::exa::Exa {
            base,
            key: key.to_string(),
            timeout,
        })),
        NAME_SEARXNG => Some(Box::new(crate::search::searxng::SearXNG {
            base,
            timeout,
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_agree_with_valid() {
        assert!(valid_name("exa") && valid_name("searxng"));
        assert!(!valid_name("nope") && !valid_name(""));
    }

    #[test]
    fn default_urls_name_the_endpoints() {
        assert_eq!(default_url(NAME_EXA), "https://api.exa.ai");
        assert_eq!(default_url("nope"), "");
        assert!(requires_key(NAME_EXA) && !requires_key(NAME_SEARXNG));
    }
}
