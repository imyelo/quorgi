//! The clock the coordination layer reads time from.
//!
//! TTL, minimum intervals, backoff and lock staleness are all judgements about the
//! passage of time, so the logic takes a clock instead of calling `Timestamp::now`
//! itself. The CLI passes [`SystemClock`]; tests pass [`ManualClock`] and move time
//! by hand.

use std::sync::Mutex;

use jiff::Timestamp;

/// The source of "now" for coordination decisions.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// Real wall-clock time.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A clock that stands still until a caller moves it.
///
/// It exists so freshness, interval and backoff boundaries can be asserted exactly,
/// without sleeping and without depending on the machine's load.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<Timestamp>,
}

impl ManualClock {
    pub fn at(now: Timestamp) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }

    /// Moves the clock forward (or backward) by whole seconds.
    pub fn advance_secs(&self, seconds: i64) {
        let mut now = self.now.lock().expect("manual clock");
        *now = Timestamp::from_second(now.as_second().saturating_add(seconds))
            .expect("a representable timestamp");
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().expect("manual clock")
    }
}
