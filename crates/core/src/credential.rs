//! Credential handling.
//!
//! Credentials are read, never written: quorgi does not refresh tokens, because a
//! second client rotating them can invalidate the owner's copy (ADR-0001).
//!
//! This slice only needs to know whether a credential can be read at all. The
//! message it returns deliberately names neither the path nor the value, so no
//! surface can leak one.

use crate::domain::{CredentialKind, CredentialRef, ErrorInfo};

/// Checks a credential that must be readable before any adapter runs.
///
/// `None` means nothing is wrong with what this slice can check. `env` and
/// `secret` credentials resolve later, when an adapter asks for the value.
pub fn unreadable(credential: &CredentialRef) -> Option<ErrorInfo> {
    if credential.kind != CredentialKind::File {
        return None;
    }

    // A missing name is a config error; treat it as unreadable rather than panicking.
    let Some(path) = credential.name.as_deref() else {
        return Some(ErrorInfo::new("credential file is not readable"));
    };

    match std::fs::File::open(path) {
        Ok(_) => None,
        Err(_) => Some(ErrorInfo::new("credential file is not readable")),
    }
}
