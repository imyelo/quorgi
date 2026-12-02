//! Provider adapters.
//!
//! One module per provider. An adapter fetches and normalises one provider's
//! numbers; it does not schedule, cache, or format. Every adapter depends on the
//! small HTTP seam in [`http`], which is what makes it testable without a network.
//!
//! # The registry
//!
//! Which providers this build can accept is one static table: id, the short name
//! people write for the product (when its letters do not suggest one), default
//! [`RefreshPolicy`], and the function that refreshes an account. [`PROVIDER_IDS`] is
//! derived from that same list, so config validation, the CLI's policy lookup and
//! dispatch cannot disagree about which ids exist. Adding a provider means one module
//! plus one name in the `registry!` list — the table row and the id list follow from
//! the module's own `ID` and default limits.
//!
//! A registered provider may still be unimplemented: its module returns
//! [`Status::Unavailable`] and nothing else. The id is then known to config and to the
//! output, while the protocol is not guessed at.

use jiff::Timestamp;

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::RefreshPolicy;
use quorgi_core::credential::ResolvedCredential;
use quorgi_core::domain::{Account, Failure, Observation, Status};

use crate::http::HttpClient;

/// Everything one refresh needs besides the account.
///
/// The client, the moment and the already-resolved credential travel together so a
/// caller cannot pass the wrong token to the wrong clock. There is deliberately no
/// cancellation token: this slice has no daemon, and the caller's 8 s lock timeout
/// already bounds how long a refresh may wait.
pub struct FetchContext<'a> {
    pub http: &'a dyn HttpClient,
    pub now: Timestamp,
    pub credential: &'a ResolvedCredential,
}

/// Whether one refresh needs a resolved credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialNeed {
    /// The adapter sends a token; an account without one is `misconfigured`.
    Required,
    /// The adapter can work without one, because the source owns its own login. A token,
    /// when the account names one, still decorates what it returns.
    Optional,
}

/// One registered provider: what it is called, when it should be refreshed, and how.
struct Registration {
    id: &'static str,
    /// The short name people write for the product, when its letters do not suggest
    /// one. `None` leaves the tab bar to derive a short name from the account label.
    short: Option<&'static str>,
    default_min_interval_secs: u64,
    default_ttl_secs: u64,
    options: &'static [&'static str],
    endpoint_paths: &'static [&'static str],
    credential: CredentialNeed,
    fetch: fn(&Account, &FetchContext<'_>) -> Result<Observation, Failure>,
}

/// Declares the registry from the modules that implement it.
///
/// The module list is the only place a provider is named twice: once by its module
/// and once here. Everything else — the id list, the table, the limits, the
/// vocabularies and the fetch entry — is read from the module's own constants, so the
/// id a config accepts and the function that runs for it cannot drift apart.
macro_rules! registry {
    (@short) => {
        None
    };
    (@short $short:literal) => {
        Some($short)
    };

    (@credential) => {
        CredentialNeed::Required
    };
    (@credential [no_credential]) => {
        CredentialNeed::Optional
    };

    ($( $([$needs:ident])? $module:ident $(=> $short:literal)? ),* $(,)?) => {
        /// Provider ids this build can validate and query, in registry order.
        pub const PROVIDER_IDS: &[&str] = &[$($module::ID),*];

        /// Every registered provider, in registry order.
        static REGISTRY: &[Registration] = &[
            $(Registration {
                id: $module::ID,
                short: registry!(@short $($short)?),
                default_min_interval_secs: $module::DEFAULT_MIN_INTERVAL_SECS,
                default_ttl_secs: $module::DEFAULT_TTL_SECS,
                options: $module::OPTIONS,
                endpoint_paths: $module::ENDPOINT_PATHS,
                credential: registry!(@credential $([$needs])?),
                fetch: $module::fetch,
            }),*
        ];
    };
}

registry!(
    codex => "CX",
    zai,
    opencode_go,
    minimax,
    newapi,
    magpie,
    qianwen,
    deepseek => "DS",
    pen => "PEN",
    // The default mode asks the CLI, which owns its own login; a token only names the
    // plan. An expired keychain entry must not fail a refresh it is not used for.
    [no_credential] antigravity => "AGY"
);

/// The registry entry for one id, if this build registers it.
fn registration(id: &str) -> Option<&'static Registration> {
    REGISTRY.iter().find(|entry| entry.id == id)
}

/// The freshness and interval settings for one provider's accounts.
///
/// The adapter owns the defaults; the config may override either value per provider.
/// `None` means this build does not register that provider, which config validation
/// already rules out.
pub fn limits(id: &str, overrides: Option<&ProviderConfig>) -> Option<RefreshPolicy> {
    let entry = registration(id)?;
    Some(policy(
        entry.default_min_interval_secs,
        entry.default_ttl_secs,
        overrides,
    ))
}

/// The short name people write for one provider's product, when the registry states
/// one: Codex is `CX`, since initials would say `CC` and `CC` is Claude Code; DeepSeek
/// is `DS` whatever casing the account's label happens to use. The tab bar prints it in
/// `{short}` ahead of anything it would derive from a label.
pub fn short(id: &str) -> Option<&'static str> {
    registration(id)?.short
}

/// The `options` keys one provider reads.
///
/// The vocabulary belongs to the adapter that consumes it, which is why a diagnosis
/// asks here rather than keeping a second list that would rot. An unregistered id has
/// no vocabulary: every option it carries is unknown.
pub fn known_options(id: &str) -> &'static [&'static str] {
    registration(id).map_or(&[], |entry| entry.options)
}

/// The endpoint paths one provider asks at.
///
/// Used to recognise a `base_url` that already carries one: the shared
/// [`common::endpoint_url`] join keeps such a path once, so it is redundant rather than
/// broken. A path that is not one of these is the one that may land on a 404.
pub fn endpoint_paths(id: &str) -> &'static [&'static str] {
    registration(id).map_or(&[], |entry| entry.endpoint_paths)
}

/// Whether a refresh of this provider needs a credential at all.
///
/// An unregistered id answers [`CredentialNeed::Required`], the stricter of the two: no
/// adapter is there to use a missing token.
pub fn credential_need(id: &str) -> CredentialNeed {
    registration(id).map_or(CredentialNeed::Required, |entry| entry.credential)
}

/// Adapter defaults, minus any `[providers.<id>]` override of either value.
///
/// One implementation for every adapter, so a provider cannot interpret the two
/// settings differently from its neighbours.
pub(crate) fn policy(
    default_min_interval_secs: u64,
    default_ttl_secs: u64,
    overrides: Option<&ProviderConfig>,
) -> RefreshPolicy {
    RefreshPolicy::new(
        overrides
            .and_then(|config| config.min_interval_secs)
            .unwrap_or(default_min_interval_secs),
        overrides
            .and_then(|config| config.ttl_secs)
            .unwrap_or(default_ttl_secs),
    )
}

/// One refresh of one account, dispatched by the account's own provider id.
///
/// The caller never names the provider: the account does. An id that passed config
/// validation always resolves here; the fallback exists only so a hand-built account
/// cannot index into the table blindly.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    match registration(account.provider.as_str()) {
        Some(entry) => (entry.fetch)(account, ctx),
        None => Err(Failure {
            status: Status::Unavailable,
            message: format!("no adapter for provider \"{}\"", account.provider),
        }),
    }
}

mod common;

pub mod antigravity;
pub mod codex;
pub mod command;
pub mod deepseek;
pub mod discover;
pub mod http;
pub mod magpie;
pub mod minimax;
pub mod newapi;
pub mod opencode_go;
pub mod pen;
pub mod pubip;
pub mod qianwen;
pub mod zai;

#[cfg(test)]
mod tests {
    use super::{PROVIDER_IDS, limits, short};
    use quorgi_core::config::ProviderConfig;

    /// The ids this build registers, in registry order.
    const EXPECTED: &[&str] = &[
        "codex",
        "zai",
        "opencode-go",
        "minimax",
        "newapi",
        "magpie",
        "qianwen",
        "deepseek",
        "pen",
        "antigravity",
    ];

    #[test]
    fn the_id_list_is_the_registry_in_order() {
        assert_eq!(PROVIDER_IDS, EXPECTED);
    }

    #[test]
    fn the_stated_short_names_are_the_ones_people_write() {
        // `codex` derives `CC` from its label, which people read as Claude Code, and
        // `deepseek` derives from whatever casing the account was given: both state theirs.
        assert_eq!(short("codex"), Some("CX"));
        assert_eq!(short("deepseek"), Some("DS"));
        assert_eq!(short("antigravity"), Some("AGY"));

        // A provider whose label already reads right states nothing and derives it.
        assert_eq!(short("zai"), None);
    }

    #[test]
    fn every_registered_provider_has_limits_and_an_override() {
        for id in PROVIDER_IDS {
            let defaults = limits(id, None).expect("registered providers have defaults");
            assert!(defaults.min_interval_secs > 0, "{id} has no interval floor");
            assert!(defaults.ttl_secs > 0, "{id} has no ttl");
            assert!(
                defaults.ttl_secs >= defaults.min_interval_secs,
                "{id} would call data stale before it may refresh it"
            );

            let both = ProviderConfig {
                min_interval_secs: Some(1),
                ttl_secs: Some(2),
            };
            let overridden = limits(id, Some(&both)).expect("registered providers have defaults");
            assert_eq!(
                overridden.min_interval_secs, 1,
                "{id} ignores its interval override"
            );
            assert_eq!(overridden.ttl_secs, 2, "{id} ignores its ttl override");
        }
    }

    #[test]
    fn an_unregistered_id_has_no_limits() {
        assert!(limits("nonexistent", None).is_none());
    }

    #[test]
    fn every_registered_provider_declares_what_a_diagnosis_asks() {
        for id in PROVIDER_IDS {
            let options = super::known_options(id);
            assert!(!options.is_empty(), "{id} reads no options?");
            assert!(
                options.contains(&"base_url"),
                "{id} must say whether it reads base_url"
            );

            let paths = super::endpoint_paths(id);
            assert!(!paths.is_empty(), "{id} appends no endpoint path");
            for path in paths {
                assert!(
                    path.starts_with('/'),
                    "{id} path \"{path}\" is not absolute"
                );
            }
        }

        assert!(super::known_options("nonexistent").is_empty());
        assert!(super::endpoint_paths("nonexistent").is_empty());
    }
}
