//! Provider adapters.
//!
//! One module per provider. An adapter fetches and normalises one provider's
//! numbers; it does not schedule, cache, or format. Every adapter depends on the
//! small HTTP seam in [`http`], which is what makes it testable without a network.

/// Provider ids this build can validate and query.
pub const PROVIDER_IDS: &[&str] = &["codex"];

/// Reports whether `id` names a provider this build knows.
pub fn is_known(id: &str) -> bool {
    PROVIDER_IDS.contains(&id)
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
