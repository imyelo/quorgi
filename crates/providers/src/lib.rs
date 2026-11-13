//! Provider adapters.
//!
//! One module per provider. An adapter fetches and normalises one provider's
//! numbers; it does not schedule, cache, or format. Every adapter depends on the
//! small HTTP seam in [`http`], which is what makes it testable without a network.

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::Limits;

/// Provider ids this build can validate and query.
pub const PROVIDER_IDS: &[&str] = &["codex"];

/// Reports whether `id` names a provider this build knows.
pub fn is_known(id: &str) -> bool {
    PROVIDER_IDS.contains(&id)
}

/// The freshness and interval settings for one provider's accounts.
///
/// The adapter owns the defaults; the config may override either value per provider.
/// `None` means this build has no adapter for that provider, which config validation
/// already rules out.
pub fn limits(id: &str, overrides: Option<&ProviderConfig>) -> Option<Limits> {
    match id {
        "codex" => Some(codex::limits(overrides)),
        _ => None,
    }
}

pub mod codex;
pub mod http;

#[cfg(test)]
mod tests {
    use super::is_known;

    #[test]
    fn codex_is_known() {
        assert!(is_known("codex"));
    }

    #[test]
    fn an_unimplemented_provider_is_not_known() {
        assert!(!is_known("zai"));
    }
}
