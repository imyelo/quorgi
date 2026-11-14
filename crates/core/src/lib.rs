//! Domain model, configuration and filesystem layout shared by every quorgi surface.
//!
//! A snapshot is the only thing a surface reads. This crate holds the shapes it is
//! stored and printed in, the config that says which accounts exist, the paths
//! everything lives under, and the coordination that decides when a refresh may run:
//! one OS lock per account, a minimum interval, a TTL and a failure backoff. It also
//! holds the tab bar's one implicit query: a stale line starts a detached refresh.

pub mod accounts;
pub mod clock;
pub mod config;
pub mod coordinator;
pub mod credential;
pub mod doctor;
pub mod domain;
pub mod envelope;
pub mod freshness;
pub mod lock;
pub mod normalise;
pub mod paths;
pub mod plugin;
pub mod redact;
pub mod setup;
pub mod state;
pub mod store;
pub mod tabbar;
pub mod trigger;

mod atomic;
