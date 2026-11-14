//! The shape a diagnosis is reported in: one list of checks, one verdict each.
//!
//! A diagnosis is a *list*, not a record with one field per problem: a new check is a
//! new row, never a new key, so a reader that understands today's ids keeps working
//! when tomorrow's build adds one. Each row is exactly `id`, `status` and `detail`:
//!
//! ```text
//! {"schema_version":1,"checks":[{"id":"file.secrets","status":"warn","detail":"…"}]}
//! ```
//!
//! `id` names the kind of check (`file.secrets`, `account.credential`) and never its
//! position, so it stays the same across runs and versions. The account a check is
//! about belongs in `detail`, because the envelope has no account field — see the CLI,
//! which prefixes the account id when it flattens its per-account blocks.
//!
//! Three verdicts describe a finding, and a fourth describes not having one:
//!
//! - `ok` — the check ran and found nothing;
//! - `warn` — something is worth fixing, but nothing is known to be broken;
//! - `fail` — the diagnosis found a problem;
//! - `skip` — the check cannot judge this, such as the expiry of a token that is not
//!   a JWT. A skip is not a pass: it says the question has no answer from these files.
//!
//! Exit codes follow from those, and are deliberately not C22's "an account failed":
//! this is not a refresh. `0` covers warns and skips, `1` is any `fail`, and `2` is a
//! check that could not look at all — an unreadable or unparseable config. A fatal
//! check is still a `fail` row, so the list explains the code.

use serde::Serialize;

/// The version of the check-list envelope this build writes. It grows, never changes.
pub const SCHEMA_VERSION: u32 = 1;

/// What one check concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Warn,
    Fail,
    Skip,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
            Self::Skip => "skip",
        }
    }
}

/// One finding: which check, what it concluded, and the sentence behind it.
///
/// `fatal` never reaches the envelope. It exists because the exit code distinguishes
/// "found a problem" from "could not read the input at all" (C35), and the difference
/// is a property of the check rather than of every `fail` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    id: &'static str,
    verdict: Verdict,
    detail: String,
    fatal: bool,
}

impl Check {
    pub fn new(id: &'static str, verdict: Verdict, detail: impl Into<String>) -> Self {
        Self {
            id,
            verdict,
            detail: detail.into(),
            fatal: false,
        }
    }

    pub fn ok(id: &'static str, detail: impl Into<String>) -> Self {
        Self::new(id, Verdict::Ok, detail)
    }

    pub fn warn(id: &'static str, detail: impl Into<String>) -> Self {
        Self::new(id, Verdict::Warn, detail)
    }

    pub fn fail(id: &'static str, detail: impl Into<String>) -> Self {
        Self::new(id, Verdict::Fail, detail)
    }

    pub fn skip(id: &'static str, detail: impl Into<String>) -> Self {
        Self::new(id, Verdict::Skip, detail)
    }

    /// A failure that also stops the check from reading its input: exit code `2`.
    pub fn fatal(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            fatal: true,
            ..Self::fail(id, detail)
        }
    }

    pub fn id(&self) -> &'static str {
        self.id
    }

    pub fn verdict(&self) -> Verdict {
        self.verdict
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// Every check one run produced, in the order they are read.
#[derive(Debug, Clone, Default)]
pub struct Report {
    checks: Vec<Check>,
}

impl Report {
    pub fn new(checks: Vec<Check>) -> Self {
        Self { checks }
    }

    pub fn push(&mut self, check: Check) {
        self.checks.push(check);
    }

    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    /// How many checks found a problem and how many found something worth fixing.
    pub fn counts(&self) -> (usize, usize) {
        let failures = self
            .checks
            .iter()
            .filter(|check| check.verdict == Verdict::Fail)
            .count();
        let warnings = self
            .checks
            .iter()
            .filter(|check| check.verdict == Verdict::Warn)
            .count();
        (failures, warnings)
    }

    /// `0` all green, `1` any problem, `2` something that could not be read (C35).
    pub fn exit_code(&self) -> u8 {
        if self.checks.iter().any(|check| check.fatal) {
            return 2;
        }
        if self
            .checks
            .iter()
            .any(|check| check.verdict == Verdict::Fail)
        {
            return 1;
        }
        0
    }

    /// The envelope: a schema version and the flat list of checks.
    pub fn render_json(&self) -> String {
        let envelope = Envelope {
            schema_version: SCHEMA_VERSION,
            checks: self
                .checks
                .iter()
                .map(|check| CheckWire {
                    id: check.id,
                    status: check.verdict.as_str(),
                    detail: &check.detail,
                })
                .collect(),
        };

        serde_json::to_string(&envelope).expect("the check list holds nothing unserialisable")
    }
}

#[derive(Debug, Serialize)]
struct Envelope<'a> {
    schema_version: u32,
    checks: Vec<CheckWire<'a>>,
}

/// One row. Field order is contractual; the keys are exactly these three.
#[derive(Debug, Serialize)]
struct CheckWire<'a> {
    id: &'static str,
    status: &'static str,
    detail: &'a str,
}

#[cfg(test)]
mod tests {
    use super::{Check, Report, SCHEMA_VERSION};
    use serde_json::Value;

    fn report(checks: Vec<Check>) -> Report {
        Report::new(checks)
    }

    #[test]
    fn a_check_row_carries_exactly_three_keys() {
        let rendered = report(vec![Check::ok("file.config", "/tmp/config.toml")]).render_json();

        assert_eq!(
            rendered,
            r#"{"schema_version":1,"checks":[{"id":"file.config","status":"ok","detail":"/tmp/config.toml"}]}"#
        );
        let value: Value = serde_json::from_str(&rendered).expect("json");
        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["checks"][0]["detail"], "/tmp/config.toml");
    }

    #[test]
    fn the_list_is_open_and_keeps_its_order() {
        let rendered = report(vec![
            Check::ok("file.config", "one"),
            Check::warn("file.secrets", "two"),
            Check::skip("account.token", "three"),
        ])
        .render_json();
        let value: Value = serde_json::from_str(&rendered).expect("json");
        let ids: Vec<&str> = value["checks"]
            .as_array()
            .expect("checks")
            .iter()
            .map(|row| row["id"].as_str().expect("id"))
            .collect();

        assert_eq!(ids, ["file.config", "file.secrets", "account.token"]);
        assert_eq!(value.as_object().expect("envelope").len(), 2);
    }

    #[test]
    fn all_green_and_warnings_exit_zero() {
        let green = report(vec![
            Check::ok("file.config", ""),
            Check::skip("account.token", ""),
        ]);
        assert_eq!(green.exit_code(), 0);

        let warned = report(vec![Check::warn("file.secrets", "")]);
        assert_eq!(warned.exit_code(), 0, "a warning is not a failure");
    }

    #[test]
    fn a_failure_exits_one_and_a_fatal_one_two() {
        assert_eq!(
            report(vec![Check::fail("config.fields", "")]).exit_code(),
            1
        );
        assert_eq!(
            report(vec![Check::fatal("config.parse", "")]).exit_code(),
            2,
            "a config that cannot be read outranks a mere finding"
        );
        assert_eq!(
            report(vec![
                Check::fatal("config.parse", ""),
                Check::fail("config.fields", ""),
            ])
            .exit_code(),
            2
        );
    }

    #[test]
    fn counts_separate_problems_from_warnings() {
        let counts = report(vec![
            Check::ok("a", ""),
            Check::warn("b", ""),
            Check::fail("c", ""),
            Check::fail("d", ""),
            Check::skip("e", ""),
        ])
        .counts();

        assert_eq!(counts, (2, 1));
    }
}
