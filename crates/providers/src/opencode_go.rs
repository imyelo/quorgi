//! The OpenCode Go adapter: registered, not implemented.
//!
//! This module exists so a config naming `opencode-go` validates and the account
//! reports one honest `unavailable` instead of being rejected before it is shown. It
//! holds no endpoint path, header name or response shape on purpose: those are written
//! against real traffic in this provider's own ticket, and a guessed URL in a stub is a
//! lie someone will trust later.
//!
//! Both limits below are uncalibrated placeholders. Nothing in this module has been
//! measured against the real service; the adapter ticket is where they get a number
//! with evidence behind it.

use quorgi_core::domain::{Account, Failure, Observation};

use crate::{FetchContext, not_implemented};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "opencode-go";

/// Uncalibrated placeholder: one refresh per five minutes at most.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 300;
/// Uncalibrated placeholder: data older than ten minutes is reported as stale.
pub const DEFAULT_TTL_SECS: u64 = 600;

/// Always the same failure: this build knows the provider's id, not its protocol.
pub fn fetch(account: &Account, _ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    Err(not_implemented(account))
}
