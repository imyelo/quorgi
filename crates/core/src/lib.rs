//! Domain model, storage, coordination and the contract shapes, shared by every surface.
//!
//! A snapshot is the only thing a surface reads. This crate holds the shapes it is
//! stored and printed in, the config that says which accounts exist, the paths
//! everything lives under, and the coordination that decides when a refresh may run:
//! one OS lock per account, a minimum interval, a TTL and a failure backoff.
//!
//! What is deliberately *not* here is the sequence of a command. Reading the
//! configuration, resolving a credential, deciding whether an account may be asked and
//! joining an account with its snapshot is `quorgi`'s job (ADR-0011), because that
//! sequence needs this crate *and* the provider registry, and because one copy of it
//! has to serve the CLI, an MCP server and any library caller. Nothing in this crate
//! prints to stdout, calls `exit`, or starts a process of ours.
//!
//! The modules fall into four groups:

// --- the domain: shapes and the rules that derive them ---
pub mod domain;
pub mod freshness;
pub mod normalise;
pub mod redact;

// --- infrastructure: where data lives and how it is written safely ---
pub mod clock;
pub mod config;
pub mod credential;
pub mod lock;
pub mod paths;
pub mod settings;
pub mod state;
pub mod store;

mod atomic;

// --- coordination: whether a refresh may happen, and what it may read ---
pub mod coordinator;
pub mod precondition;
pub mod trigger;

// --- the contract and the surfaces' input shapes ---
pub mod accounts;
pub mod doctor;
pub mod envelope;
pub mod tabbar;

// --- one host's integration: Herdr's manifest and its config file ---
pub mod plugin;
pub mod setup;
