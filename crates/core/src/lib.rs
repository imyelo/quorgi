//! Domain model, configuration and filesystem layout shared by every quorgi surface.
//!
//! A snapshot is the only thing a surface reads. This crate holds the shapes it is
//! stored and printed in, the config that says which accounts exist, and the paths
//! everything lives under.

pub mod config;
pub mod credential;
pub mod domain;
pub mod envelope;
pub mod normalise;
pub mod paths;
pub mod store;
