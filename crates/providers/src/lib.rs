//! Provider adapters.
//!
//! One module per provider. An adapter fetches and normalises one provider's
//! numbers; it does not schedule, cache, or format. Until an adapter exists, this
//! crate's job is to say which providers a build can route.

/// Provider ids this build can validate and, eventually, query.
pub const PROVIDER_IDS: &[&str] = &["codex"];

/// Reports whether `id` names a provider this build knows.
pub fn is_known(id: &str) -> bool {
    PROVIDER_IDS.contains(&id)
}

pub mod codex {
    //! The Codex adapter.
    //!
    //! Fetching and normalising arrive in the next ticket; the module is present so
    //! the shape of this crate is already the one adapters are added to.
}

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
