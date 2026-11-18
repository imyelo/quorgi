//! What a refresh must find true before it asks any provider.
//!
//! A precondition is optional, global and pure: the parsed configuration lives here,
//! beside the rule that judges it. This module never does I/O — the caller resolves
//! the facts (the machine's public IP, which needs the network), and the rule only
//! decides whether the refresh may run.
//!
//! No configuration passes. A condition that cannot be judged is held rather than
//! passed, because the feature exists to keep requests off the wrong network.

use std::net::IpAddr;

/// `[precondition]`: the conditions a refresh must meet, if any are configured.
///
/// Every condition is its own table and a refresh must satisfy all of them; v1 knows
/// one kind, `public_ip`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreconditionConfig {
    /// `[precondition.public_ip]`: the public address a refresh must come from.
    pub public_ip: Option<PublicIpConfig>,
}

/// `[precondition.public_ip]`: query only from one of these public addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicIpConfig {
    /// Addresses any one of which passes. Never empty: the parser rejects an empty
    /// list, because a condition no address can satisfy would hold forever.
    pub expect: Vec<IpAddr>,
    /// An echo endpoint to ask instead of the built-in list.
    pub endpoint: Option<String>,
}

/// What one invocation resolved before any provider was asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// The machine's public address, when an echo endpoint answered with one.
    pub public_ip: Option<IpAddr>,
}

/// What a refresh may do once its preconditions are judged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every configured condition holds: the refresh runs.
    Pass,
    /// A condition failed. The reason is a full sentence a person can act on, and it
    /// is what the held snapshot carries.
    Hold { reason: String },
}

/// Judges the configured conditions against what this invocation resolved.
///
/// No configuration passes, because the feature is off. A condition whose fact was
/// not resolved holds rather than passes: an undetermined environment is treated as
/// the wrong one, since keeping requests off the wrong network is the point.
pub fn evaluate(config: Option<&PreconditionConfig>, facts: &Facts) -> Verdict {
    let Some(config) = config else {
        return Verdict::Pass;
    };

    if let Some(public_ip) = &config.public_ip {
        return evaluate_public_ip(public_ip, facts.public_ip);
    }

    Verdict::Pass
}

fn evaluate_public_ip(condition: &PublicIpConfig, actual: Option<IpAddr>) -> Verdict {
    let Some(actual) = actual else {
        return Verdict::Hold {
            reason: "public IP unknown: no echo endpoint answered".to_string(),
        };
    };

    if condition.expect.contains(&actual) {
        return Verdict::Pass;
    }

    let want: Vec<String> = condition.expect.iter().map(ToString::to_string).collect();
    Verdict::Hold {
        reason: format!("public IP mismatch: got {actual}, want {}", want.join(", ")),
    }
}
