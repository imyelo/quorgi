//! One rule for how old an observation is, and whether that makes it stale.
//!
//! A snapshot carries no freshness of its own: the provider's configured TTL decides.
//! Both the coordinator's "may this answer without a request?" gate and the printed
//! `age_secs` / `stale` fields measure age here, so the two cannot drift apart.
//!
//! `stale` is strictly `age > ttl`. The boundary belongs to the fresh side, a
//! snapshot that was never observed is not stale, and an unknown target never makes
//! anything stale.

use jiff::Timestamp;

/// How old an observation is at one moment, judged against one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Freshness {
    /// Whole seconds since observation; `None` when the snapshot was never observed.
    pub age_secs: Option<u64>,
    /// True only when an observed age is strictly greater than the target.
    pub stale: bool,
}

impl Freshness {
    /// Measures `observed_at` at `now` against `ttl_secs`.
    ///
    /// A clock that moves backwards yields an age of zero, never a negative number.
    pub fn measure(observed_at: Option<Timestamp>, now: Timestamp, ttl_secs: Option<u64>) -> Self {
        let age_secs = observed_at
            .map(|observed| now.as_second().saturating_sub(observed.as_second()).max(0) as u64);
        let stale = match (age_secs, ttl_secs) {
            (Some(age), Some(ttl)) => age > ttl,
            _ => false,
        };

        Self { age_secs, stale }
    }

    /// Whether this observation may answer without a request: observed and not stale.
    pub fn is_fresh(self) -> bool {
        self.age_secs.is_some() && !self.stale
    }
}
