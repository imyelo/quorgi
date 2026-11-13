//! Provider adapters.
//!
//! One module per provider. An adapter fetches and normalises one provider's
//! numbers; it does not schedule, cache, or format. Every adapter depends on the
//! small HTTP seam in [`http`], which is what makes it testable without a network.

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::RefreshPolicy;

/// Provider ids this build can validate and query.
pub const PROVIDER_IDS: &[&str] = &["codex"];

/// The freshness and interval settings for one provider's accounts.
///
/// The adapter owns the defaults; the config may override either value per provider.
/// `None` means this build has no adapter for that provider, which config validation
/// already rules out.
pub fn limits(id: &str, overrides: Option<&ProviderConfig>) -> Option<RefreshPolicy> {
    match id {
        "codex" => Some(codex::limits(overrides)),
        _ => None,
    }
}

pub mod codex;
pub mod http;
