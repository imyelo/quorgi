//! Precondition policy, exercised without a config file, a network or a clock.
//!
//! Each case gives a configured condition and the facts one invocation resolved, and
//! asserts the verdict — which is the whole job of the module.

use std::net::IpAddr;

use quorgi_core::precondition::{Facts, PreconditionConfig, PublicIpConfig, Verdict, evaluate};

fn address(text: &str) -> IpAddr {
    text.parse().expect("an IP address")
}

fn configured(expect: &[&str]) -> PreconditionConfig {
    PreconditionConfig {
        public_ip: Some(PublicIpConfig {
            expect: expect.iter().map(|text| address(text)).collect(),
            endpoint: None,
        }),
    }
}

fn with_ip(text: &str) -> Facts {
    Facts {
        public_ip: Some(address(text)),
    }
}

#[test]
fn an_unconfigured_precondition_passes_every_refresh() {
    let facts = Facts::default();

    assert_eq!(evaluate(None, &facts), Verdict::Pass);
    assert_eq!(
        evaluate(Some(&PreconditionConfig::default()), &facts),
        Verdict::Pass
    );
}

#[test]
fn a_matching_public_ip_passes() {
    let config = configured(&["203.0.113.7"]);

    assert_eq!(
        evaluate(Some(&config), &with_ip("203.0.113.7")),
        Verdict::Pass
    );
}

#[test]
fn any_listed_address_passes() {
    let config = configured(&["203.0.113.7", "198.51.100.4"]);

    assert_eq!(
        evaluate(Some(&config), &with_ip("203.0.113.7")),
        Verdict::Pass
    );
    assert_eq!(
        evaluate(Some(&config), &with_ip("198.51.100.4")),
        Verdict::Pass
    );
}

#[test]
fn a_mismatched_public_ip_holds_and_states_what_it_got_and_wants() {
    let config = configured(&["203.0.113.7", "2001:db8::1"]);

    assert_eq!(
        evaluate(Some(&config), &with_ip("198.51.100.4")),
        Verdict::Hold {
            reason: "public IP mismatch: got 198.51.100.4, want 203.0.113.7, 2001:db8::1"
                .to_string(),
        }
    );
}

#[test]
fn an_ipv6_address_is_compared_as_its_own_family() {
    let config = configured(&["2001:db8::1"]);

    assert_eq!(
        evaluate(Some(&config), &with_ip("2001:db8::1")),
        Verdict::Pass
    );
    assert!(
        matches!(
            evaluate(Some(&config), &with_ip("203.0.113.7")),
            Verdict::Hold { .. }
        ),
        "a v4 address does not stand in for the configured v6 one"
    );
}

#[test]
fn an_undetermined_public_ip_holds_rather_than_passing() {
    let config = configured(&["203.0.113.7"]);

    assert_eq!(
        evaluate(Some(&config), &Facts::default()),
        Verdict::Hold {
            reason: "public IP unknown: no echo endpoint answered".to_string(),
        },
        "fail closed: no answer from an echo endpoint is treated as the wrong network"
    );
}
