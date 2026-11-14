//! Provider adapters.
//!
//! One module per provider. An adapter fetches and normalises one provider's
//! numbers; it does not schedule, cache, or format. Every adapter depends on the
//! small HTTP seam in [`http`], which is what makes it testable without a network.
//!
//! # The registry
//!
//! Which providers this build can accept is one static table: id, default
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

/// One registered provider: what it is called, when it should be refreshed, and how.
struct Registration {
    id: &'static str,
    default_min_interval_secs: u64,
    default_ttl_secs: u64,
    fetch: fn(&Account, &FetchContext<'_>) -> Result<Observation, Failure>,
}

/// Declares the registry from the modules that implement it.
///
/// The module list is the only place a provider is named twice: once by its module
/// and once here. Everything else — the id list, the table, the limits and the fetch
/// entry — is read from the module's own constants, so the id a config accepts and
/// the function that runs for it cannot drift apart.
macro_rules! registry {
    ($($module:ident),* $(,)?) => {
        /// Provider ids this build can validate and query, in registry order.
        pub const PROVIDER_IDS: &[&str] = &[$($module::ID),*];

        /// Every registered provider, in registry order.
        static REGISTRY: &[Registration] = &[
            $(Registration {
                id: $module::ID,
                default_min_interval_secs: $module::DEFAULT_MIN_INTERVAL_SECS,
                default_ttl_secs: $module::DEFAULT_TTL_SECS,
                fetch: $module::fetch,
            }),*
        ];
    };
}

registry!(codex, zai, opencode_go, minimax, newapi, magpie);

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

/// The failure a registered-but-unimplemented adapter reports.
///
/// One message for every stub, so five unimplemented providers cannot drift into five
/// different explanations. It says only what is true: the id is known, the protocol is
/// not.
pub(crate) fn not_implemented(account: &Account) -> Failure {
    Failure {
        status: Status::Unavailable,
        message: format!(
            "provider \"{}\" is registered but its adapter is not implemented yet",
            account.provider
        ),
    }
}

pub mod codex;
pub mod http;
pub mod magpie;
pub mod minimax;
pub mod newapi;
pub mod opencode_go;
pub mod zai;

#[cfg(test)]
mod tests {
    use super::{PROVIDER_IDS, limits};
    use quorgi_core::config::ProviderConfig;

    /// The five ids this ticket adds, plus the one adapter that was already here.
    const EXPECTED: &[&str] = &["codex", "zai", "opencode-go", "minimax", "newapi", "magpie"];

    #[test]
    fn the_id_list_is_the_registry_in_order() {
        assert_eq!(PROVIDER_IDS, EXPECTED);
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
}
