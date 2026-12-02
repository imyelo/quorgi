//! The Antigravity adapter: the CLI's own report, or the same numbers over the wire.
//!
//! Antigravity — Google's agent suite, and the CLI this machine runs as `agy` — sells a
//! consumer plan. Its limits exist in two model families, each with a five-hour and a
//! weekly window, and its own panel draws them. There is no published usage API.
//!
//! # Two modes
//!
//! `options.mode` chooses where the numbers come from (ADR-0019). Nothing inspects the
//! credential to guess it, so a mode is a decision a person wrote down.
//!
//! - **Command mode**, the default: quorgi runs the CLI and reads its answer.
//!
//!   ```text
//!   agy -p /quota --output-format json --log-file <null>
//!   ```
//!
//!   The CLI owns the login, refreshes its own token and holds whatever the service
//!   expects of its client. The account therefore needs no credential, and quorgi sends
//!   nothing to Google. The answer carries `command.data.groups[].buckets[]`, each
//!   bucket with an `id`, a `window`, a `remaining_fraction` and a `reset_time`.
//!
//! - **HTTP mode** (`options.mode = "http"`): quorgi reads the OAuth token the CLI keeps
//!   in the OS keychain as `gemini/antigravity` and asks the AI Code service itself:
//!
//!   ```text
//!   POST https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary
//!   Authorization: Bearer <the CLI's OAuth token>
//!   User-Agent: antigravity/cli/…
//!   {"project":"aicode-consumers"}
//!   ```
//!
//!   The endpoint is the one the CLI's panel is built from, but it answers only a client
//!   that names itself the CLI: with any other `User-Agent` it refuses with `403` and a
//!   licence message. Sending the CLI's name is an impersonation quorgi would rather not
//!   make; it is kept as an opt-in second mode, and `.scratch/antigravity-provider/`
//!   records the upstream request for a licence that would remove it. A person who turns
//!   this mode on has decided the trade for themselves.
//!
//! # What becomes a window
//!
//! One window per bucket, keyed by its `bucketId`. `remainingFraction` is the only
//! quantity either wire states, so a window carries percentages and nothing else:
//! percentages are derived, and no used/limit pair is invented from a fraction.
//!
//! A zero `remainingFraction` arrives absent, because the body is proto3 JSON and the
//! field sits at its default. An absent fraction is read as zero: that is the exhausted
//! limit the panel draws as `0%`, and it must keep its window. Only a bucket with no
//! `bucketId` is dropped, because naming it would mean deriving an id from a display
//! sentence.
//!
//! The two families share the bucket names `Weekly Limit Remaining` and `Five Hour Limit
//! Remaining`, so the name is built from the provider's own id prefix and the span:
//! `Gemini · 7d` and `3P · 5h`. `3P` is the provider's word for its third-party models
//! (Claude and GPT), kept rather than expanded to a label the data does not state. The
//! span comes from the `window` label through the shared duration name: `weekly` is
//! seven days, and a number with a unit (`5h`, `90m`, `2d`) states its own length. A
//! label that does neither — `monthly`, whose length is a calendar fact — keeps its own
//! text rather than a guessed one, sorts last in its family, and is never promoted.
//!
//! A third-party bucket may state no reset. Command mode reports that as the zero
//! instant, which is how a person would read `1970-01-01T00:00:00Z` in a countdown;
//! HTTP mode omits the field. Both become `resets_at: None`, and the Gemini clock is
//! never copied onto them.
//!
//! Within a family the short window comes first, which is what the rest of the ledger
//! does: both wires list the weekly bucket above the five-hour one, and the numbers are
//! read top-down.
//!
//! No window is marked primary: both families have a five-hour and a weekly window, and
//! the coordinator promotes the shortest (C30).
//!
//! # The plan
//!
//! `GET https://aicode.googleapis.com/v1alpha:fetchLicenses` names the tier, observed as
//! `Google AI Pro`. It is a decoration, so every failure here is silent and a missing
//! label never costs the numbers. It needs the keychain token, so a command-mode account
//! with no credential shows no plan; that is the whole of what the label costs.
//!
//! # Failures
//!
//! HTTP mode: 401 is `unauthenticated`; 429 is `rate_limited`; 403 stays ungrouped,
//! because the service answers it for a refused token, a missing licence and a client it
//! does not know. Everything else — a transport error, a malformed body, a body with no
//! `groups` — is `unavailable`.
//!
//! Command mode: a missing binary and an unreadable `options.binary` are `misconfigured`;
//! a child that outlives its deadline, exits non-zero, or prints something that is not a
//! report is `unavailable`; a report whose `status` is not `SUCCESS` is `unauthenticated`
//! when its own error says so and `unavailable` otherwise. The CLI exits 0 when it is
//! signed out, so its exit status alone is never the verdict.
//!
//! # Confidence in the shape
//!
//! `tests/fixtures/recorded/antigravity-2026-12-02/` holds both bodies captured from this
//! machine on 2026-12-02, on a Google AI Pro account: the CLI's report and the internal
//! answer. Fractions and instants were replaced with one nominal set before the bytes
//! were committed, so the fixtures keep the shape and none of one account's live state;
//! `meta.toml` states exactly what moved. The conditions of ADR-0013 hold for the wire —
//! JSON, a stored read-only credential, and failure as a status — and the follow-up in
//! `.scratch/` asks the vendor for a licence that would let a client ask without
//! borrowing its name.

use std::collections::HashSet;

use serde::Deserialize;

use quorgi_core::domain::{Account, Failure, Observation, Status, Window, WindowKind};
use quorgi_core::normalise::{dedupe_id, duration_id, window_name};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::command::{CommandError, Invocation, Runner, SystemRunner};
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, lenient_number, lenient_text, parse_timestamp, refusal_message,
    status_location, unavailable,
};
use crate::http::{HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "antigravity";

/// Where the AI Code service lives, and which call answers a consumer plan.
pub const DEFAULT_BASE_URL: &str = "https://daily-cloudcode-pa.googleapis.com";

/// The call that returns the plan's quota groups.
const QUOTA_PATH: &str = "/v1internal:retrieveUserQuotaSummary";

/// Where the licence that names the plan lives. A different host, and no credential of
/// its own: the same OAuth token opens both.
const LICENSES_BASE_URL: &str = "https://aicode.googleapis.com";

/// The second call, which names the plan.
const LICENSES_PATH: &str = "/v1alpha:fetchLicenses";

/// One refresh per five minutes at most: both windows move with use, not with the clock.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 300;

/// Data older than thirty minutes is reported as stale.
pub const DEFAULT_TTL_SECS: u64 = 1_800;

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["mode", "binary", "base_url"];

/// The endpoint paths this adapter asks at, on any configured host.
pub const ENDPOINT_PATHS: &[&str] = &[QUOTA_PATH, LICENSES_PATH];

/// One refusal's quoted body.
const SNIPPET_CHARS: usize = 120;

/// What a refusal blames.
const SUBJECT: &str = "the Antigravity credential";

/// The five-hour bucket's span, in seconds.
const FIVE_HOURS_SECS: u64 = 18_000;

/// The weekly bucket's span, in seconds.
const WEEK_SECS: u64 = 604_800;

/// The daily bucket's span, in seconds, for a label this build has not seen yet.
const DAY_SECS: u64 = 86_400;

/// The project the consumer service meters. The CLI asks under this one name, and any
/// other value reads a different scope.
const QUOTA_PROJECT: &str = "aicode-consumers";

/// The program command mode runs when `options.binary` says nothing.
const DEFAULT_COMMAND: &str = "agy";

/// The command mode asks for the same panel a person sees, in a shape a parser reads.
///
/// `--log-file` matters: every run otherwise leaves a fresh log in the CLI's own data
/// directory, which at a five-minute refresh is a few hundred files a day.
const COMMAND_ARGS: &[&str] = &["-p", "/quota", "--output-format", "json", "--log-file"];

/// The CLI's own update check must not run inside a refresh.
const DISABLE_AUTO_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// The CLI takes twelve to twenty-five seconds on this machine — it starts a language
/// server before it answers — so the deadline is well above that and well below the
/// minute its own signed-out wait would take.
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// The name this client sends in HTTP mode.
///
/// The service routes on it: the CLI's own product name opens the consumer report, and
/// anything else is refused. Borrowed, not owned — see the module note.
const CLI_USER_AGENT: &str =
    "antigravity/cli/1.5.20 (aidev_client; os_type=darwin; arch=arm64; auth_method=consumer)";

/// Where the CLI's log may go without leaving a file behind.
#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

/// The words a signed-out CLI uses in its own error, which is how its report is read.
const AUTH_MARKERS: &[&str] = &["authentication", "not logged in", "sign in", "signin"];

/// How this account's numbers arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Run the CLI and read its report. The default, and the only mode that needs no
    /// credential.
    Command,
    /// Ask the AI Code service with the CLI's stored token.
    Http,
}

impl Mode {
    /// The mode an account's options select, or the failure that says why not.
    ///
    /// A value that is neither spelling is `misconfigured` and names both, because a typo
    /// must be fixable from the message rather than silently resolving to a default.
    /// With no `options.mode`, an account resolves to command mode: the CLI owns the
    /// login, so that is the mode that works for a fresh account with no credential.
    pub fn resolve(mode: Option<&str>) -> Result<Self, Failure> {
        match mode.map(str::trim).filter(|value| !value.is_empty()) {
            None => Ok(Self::Command),
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "command" => Ok(Self::Command),
                "http" => Ok(Self::Http),
                _ => Err(Failure::misconfigured(format!(
                    "the antigravity provider's options.mode must be \"command\" or \"http\", and this account declares \"{value}\""
                ))),
            },
        }
    }
}

/// Fetches and normalises one account: the windows and the plan, or the failure that
/// explains why neither arrived.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    fetch_with(account, ctx, &SystemRunner)
}

/// The same refresh, with the child-process seam passed in.
///
/// The registry calls [`fetch`], which uses the real runner. Tests call this one with a
/// stub, so command mode is exercised without the vendor's binary installed.
pub fn fetch_with(
    account: &Account,
    ctx: &FetchContext<'_>,
    runner: &dyn Runner,
) -> Result<Observation, Failure> {
    match Mode::resolve(account.option_text("mode").as_deref())? {
        Mode::Command => from_command(account, ctx, runner),
        Mode::Http => from_http(account, ctx),
    }
}

/// The CLI's own report, which needs no credential and sends quorgi nothing.
fn from_command(
    account: &Account,
    ctx: &FetchContext<'_>,
    runner: &dyn Runner,
) -> Result<Observation, Failure> {
    let program = account
        .option_text("binary")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_COMMAND.to_string());

    let args = COMMAND_ARGS
        .iter()
        .copied()
        .chain(std::iter::once(NULL_DEVICE));
    let invocation = Invocation::new(program.as_str(), args, COMMAND_TIMEOUT)
        .env(DISABLE_AUTO_UPDATE.0, DISABLE_AUTO_UPDATE.1);

    let redactor = redactor(ctx);
    let output = runner
        .run(&invocation)
        .map_err(|error| command_failure(&program, error))?;

    if !output.succeeded() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&output.stdout).into_owned()
        } else {
            stderr.into_owned()
        };
        return Err(failure_with_snippet(
            Status::Unavailable,
            format!(
                "the Antigravity CLI exited with {}",
                output
                    .status
                    .map_or_else(|| "no status".to_string(), |code| code.to_string())
            ),
            &detail,
            &redactor,
            SNIPPET_CHARS,
            MAX_ERROR_CHARS,
        ));
    }

    let envelope: Envelope = serde_json::from_slice(&output.stdout).map_err(|_| {
        unavailable("the Antigravity CLI answered with something that is not a quota report")
    })?;

    if let Some(status) = envelope.status.as_deref()
        && !status.eq_ignore_ascii_case("SUCCESS")
    {
        let message = envelope
            .error
            .unwrap_or_else(|| format!("the Antigravity CLI reported {status}"));
        return Err(command_refusal(&message, &redactor));
    }

    let groups = envelope
        .command
        .and_then(|command| command.data)
        .and_then(|data| data.groups)
        .ok_or_else(|| unavailable("the Antigravity CLI answered without a quota report"))?;

    Ok(Observation {
        // The label still needs the keychain token; a credential-free account has none.
        plan: plan_name(ctx),
        windows: windows_of(&groups),
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        source_time: None,
    })
}

/// The service's own answer, read with the token the CLI already stores.
fn from_http(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    let Some(token) = ctx.credential.access_token.as_deref() else {
        return Err(Failure::misconfigured(
            "the antigravity provider in http mode needs the CLI's OAuth token; use credential = { kind = \"keychain\", name = \"gemini/antigravity\" }, or leave options.mode unset to ask the CLI instead",
        ));
    };

    let redactor = redactor(ctx);
    let base = base_url_or(account, DEFAULT_BASE_URL);
    let body = format!("{{\"project\":\"{QUOTA_PROJECT}\"}}");

    let request = HttpRequest::post(endpoint_url(&base, QUOTA_PATH), body)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", CLI_USER_AGENT);

    let response = match ctx.http.execute(&request) {
        Ok(response) => response,
        Err(error) => {
            return Err(unavailable(describe_http_error(
                &error,
                &redactor,
                MAX_ERROR_CHARS,
            )));
        }
    };

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, &redactor));
    }

    let parsed: QuotaResponse = match serde_json::from_slice(&response.body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };

    let Some(groups) = parsed.groups else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a quota report",
            response.status
        )));
    };

    Ok(Observation {
        plan: plan_name(ctx),
        windows: windows_of(&groups),
        // The account holds a subscription, not money.
        balances: Vec::new(),
        // A plan with limits is not an account without one.
        unlimited: false,
        reset_cards: None,
        // The body states reset moments, not when they were observed.
        source_time: None,
    })
}

/// Everything in the response is redacted against the token that opened it.
fn redactor(ctx: &FetchContext<'_>) -> Redactor {
    let mut redactor = Redactor::new();
    if let Some(token) = ctx.credential.access_token.as_deref() {
        redactor = redactor.with_secret(token.to_owned());
    }
    redactor
}

/// The sentence a child that never answered earns.
fn command_failure(program: &str, error: CommandError) -> Failure {
    match error {
        CommandError::Missing(detail) => Failure::misconfigured(format!(
            "cannot run the Antigravity CLI \"{program}\": {detail}; install it, or set options.binary to its path"
        )),
        CommandError::Timeout => unavailable(format!(
            "the Antigravity CLI \"{program}\" did not answer within {} seconds; if it is signed out, run it once and sign in",
            COMMAND_TIMEOUT.as_secs()
        )),
        CommandError::Failed(detail) => unavailable(format!(
            "the Antigravity CLI \"{program}\" could not be run: {detail}"
        )),
    }
}

/// What a report whose `status` is not `SUCCESS` means.
///
/// The CLI reports a signed-out account this way, so its own error decides whether the
/// credential is the thing to fix. It exits 0 while doing so, which is why this reads the
/// body rather than the exit status.
fn command_refusal(message: &str, redactor: &Redactor) -> Failure {
    let lowered = message.to_ascii_lowercase();
    let status = if AUTH_MARKERS.iter().any(|marker| lowered.contains(marker)) {
        Status::Unauthenticated
    } else {
        Status::Unavailable
    };

    failure_with_snippet(
        status,
        if status == Status::Unauthenticated {
            "the Antigravity CLI is not signed in; run it once and sign in".to_string()
        } else {
            "the Antigravity CLI could not read the quota".to_string()
        },
        message,
        redactor,
        SNIPPET_CHARS,
        MAX_ERROR_CHARS,
    )
}

/// Every group's buckets, as one window per bucket, shortest span first.
///
/// The wire lists a family's weekly limit above its five-hour one, and the ledger is read
/// top-down: a weekly figure above the five-hour figure reads as the headline, when the
/// five-hour one is the number that moves today. Every other adapter here states the
/// short window first, so the family is ordered the same way. Families keep the order the
/// provider put them in, and a bucket whose span this build does not know sorts last
/// rather than being guessed at.
fn windows_of(groups: &[Group]) -> Vec<Window> {
    let mut used_ids = HashSet::new();
    let mut windows = Vec::new();

    for group in groups {
        let first = windows.len();
        for bucket in &group.buckets {
            if let Some(window) = window_of(bucket, &mut used_ids) {
                windows.push(window);
            }
        }

        // Stable, so two buckets of the same span keep the provider's order.
        windows[first..].sort_by_key(|window| window.duration_secs.unwrap_or(u64::MAX));
    }

    windows
}

/// One bucket as one window, or `None` when it states no identifier.
///
/// A bucket without a `bucketId` would need an id derived from a display sentence, so it
/// does not become a guess.
///
/// An absent `remainingFraction` is **zero**, not unknown: the wire is proto3 JSON, which
/// omits a field at its default value, and the panel draws such a bucket as `0%`
/// (observed on an exhausted `3p-5h` on 2026-11-26). Dropping the window would hide the
/// one number a person most needs — the limit they have run out of.
fn window_of(bucket: &Bucket, used_ids: &mut HashSet<String>) -> Option<Window> {
    let key = bucket
        .bucket_id
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())?;

    let fraction = bucket.remaining_fraction.unwrap_or(0.0);
    if !fraction.is_finite() {
        return None;
    }
    let remaining_percent = (fraction * 100.0).clamp(0.0, 100.0);
    let used_percent = (100.0 - remaining_percent).clamp(0.0, 100.0);

    let duration_secs = bucket.window.as_deref().and_then(duration_of);
    let span = bucket
        .window
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(|label| duration_secs.map_or_else(|| label.to_string(), duration_id))
        .or_else(|| bucket.display_name.clone())
        .unwrap_or_else(|| key.to_string());

    let name = match group_token(key) {
        Some(group) => format!("{group} · {span}"),
        None => span,
    };

    Some(Window {
        id: dedupe_id(key.to_string(), used_ids),
        name: window_name(Some(&name), key),
        // Both families carry the same two spans, so no one window represents the
        // account; the coordinator promotes the shortest (C30).
        primary: false,
        kind: WindowKind::Recurring,
        duration_secs,
        anchor: None,
        starts_at: None,
        resets_at: reset_of(bucket),
        expires_at: None,
        // The provider states a fraction, not a used/limit pair.
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(used_percent),
        remaining_percent: Some(remaining_percent),
    })
}

/// The bucket's reset, or `None` when it states no clock.
///
/// Command mode writes the zero instant for a bucket the service gave no reset — the
/// third-party five-hour window. Read as a moment it is 1970, which is not a countdown
/// anyone means; read as "no reset" it matches HTTP mode, where the field is absent.
fn reset_of(bucket: &Bucket) -> Option<jiff::Timestamp> {
    bucket
        .reset_time
        .as_deref()
        .and_then(parse_timestamp)
        .filter(|moment| moment.as_second() > 0)
}

/// The family a bucket belongs to, read from the provider's own id prefix.
///
/// `gemini-weekly` becomes `Gemini` and `3p-weekly` becomes `3P`. An id with no
/// separator names no family, and the window keeps the span alone.
fn group_token(key: &str) -> Option<String> {
    let prefix = key.split_once('-')?.0.trim();
    if prefix.is_empty() {
        return None;
    }

    let mut characters = prefix.chars();
    let first = characters.next()?;
    let mut token = String::new();
    if first.is_ascii_digit() {
        token.push_str(&prefix.to_ascii_uppercase());
    } else {
        token.extend(first.to_uppercase());
        token.push_str(characters.as_str());
    }

    Some(token)
}

/// The span a provider label names, when the label states one.
///
/// The wire states a label, never a length, so the label has to be read. Two forms are
/// understood, and the second is the one that keeps this from being a closed list:
///
/// - the panel's own words: `weekly`, and the spellings the five-hour window has been
///   seen under;
/// - a number with a unit — `5h`, `90m`, `2d`, `3w` — which states its own length, so a
///   provider that moves from a five-hour to a three-hour window is read without this
///   build changing.
///
/// A label in neither form states no length, and none is invented. `monthly` is the case
/// that matters: a calendar month has no fixed number of seconds, and a guess would put a
/// wrong countdown on the ledger. Such a window keeps its label as its name, sorts last
/// in its family, and never becomes the primary — all of which say "unknown", rather than
/// saying something false.
fn duration_of(label: &str) -> Option<u64> {
    let label = label.trim().to_ascii_lowercase();

    match label.as_str() {
        "weekly" | "week" => return Some(WEEK_SECS),
        "daily" | "day" => return Some(DAY_SECS),
        "five-hour" | "five hour" | "5-hour" => return Some(FIVE_HOURS_SECS),
        _ => {}
    }

    // Units go longest-first so a suffix cannot be read as a shorter one by accident.
    for (unit, seconds) in [
        ("w", WEEK_SECS),
        ("d", DAY_SECS),
        ("h", 3_600),
        ("m", 60),
        ("s", 1),
    ] {
        if let Some(count) = label.strip_suffix(unit) {
            let Ok(count) = count.trim().parse::<u64>() else {
                return None;
            };
            return count.checked_mul(seconds).filter(|span| *span > 0);
        }
    }

    None
}

/// The plan the account is on, or `None` when there is no token or the call did not
/// answer.
///
/// Every failure here is silent by design: the label decorates the numbers, and a
/// decoration that did not arrive must not replace them with a failure.
fn plan_name(ctx: &FetchContext<'_>) -> Option<String> {
    let token = ctx.credential.access_token.as_deref()?;

    let request = HttpRequest::get(endpoint_url(LICENSES_BASE_URL, LICENSES_PATH))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = ctx.http.execute(&request).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let parsed: LicensesResponse = serde_json::from_slice(&response.body).ok()?;
    parsed
        .licenses
        .into_iter()
        .find_map(|license| license.tier_display_name)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    // 403 is left ungrouped: the service uses it for a refused token, an account without
    // the licence, and a client whose `User-Agent` it does not recognise.
    let kind = classify_status(status, false);
    let message = refusal_message(kind, SUBJECT, &status_location(status, None));

    let detail = serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.error)
        .and_then(|error| error.message)
        .map(|message| message.trim().to_string())
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());

    failure_with_snippet(
        kind,
        message,
        &detail,
        redactor,
        SNIPPET_CHARS,
        MAX_ERROR_CHARS,
    )
}

/// The CLI's report. Only the groups are drawn; the fields around them describe the run.
#[derive(Debug, Default, Deserialize)]
struct Envelope {
    #[serde(default, deserialize_with = "lenient_text")]
    status: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    error: Option<String>,
    #[serde(default)]
    command: Option<CommandAnswer>,
}

#[derive(Debug, Default, Deserialize)]
struct CommandAnswer {
    #[serde(default)]
    data: Option<CommandData>,
}

#[derive(Debug, Default, Deserialize)]
struct CommandData {
    #[serde(default)]
    groups: Option<Vec<Group>>,
}

/// The service's answer: the same groups at the top level.
#[derive(Debug, Default, Deserialize)]
struct QuotaResponse {
    #[serde(default)]
    groups: Option<Vec<Group>>,
}

/// One model family and its two windows.
#[derive(Debug, Default, Deserialize)]
struct Group {
    #[serde(default)]
    buckets: Vec<Bucket>,
}

/// One limit as either wire states it.
///
/// The two wires name the same facts differently — `bucketId`/`id`, `displayName`/`name`,
/// `remainingFraction`/`remaining_fraction`, `resetTime`/`reset_time` — so one struct
/// reads both rather than two structs that would drift apart.
#[derive(Debug, Default, Deserialize)]
struct Bucket {
    #[serde(
        default,
        rename = "bucketId",
        alias = "id",
        deserialize_with = "lenient_text"
    )]
    bucket_id: Option<String>,
    #[serde(
        default,
        rename = "displayName",
        alias = "name",
        deserialize_with = "lenient_text"
    )]
    display_name: Option<String>,
    #[serde(
        default,
        rename = "window",
        alias = "refreshWindowLabel",
        deserialize_with = "lenient_text"
    )]
    window: Option<String>,
    #[serde(
        default,
        rename = "remainingFraction",
        alias = "remaining_fraction",
        deserialize_with = "lenient_number"
    )]
    remaining_fraction: Option<f64>,
    #[serde(
        default,
        rename = "resetTime",
        alias = "reset_time",
        deserialize_with = "lenient_text"
    )]
    reset_time: Option<String>,
}

/// The license answer. Only the tier's display name is read.
#[derive(Debug, Default, Deserialize)]
struct LicensesResponse {
    #[serde(default)]
    licenses: Vec<License>,
}

#[derive(Debug, Default, Deserialize)]
struct License {
    #[serde(default, rename = "tierDisplayName", deserialize_with = "lenient_text")]
    tier_display_name: Option<String>,
}

/// The service's refusal envelope: `{"error":{"message":"…"}}`.
#[derive(Debug, Default, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ErrorBody>,
}

#[derive(Debug, Default, Deserialize)]
struct ErrorBody {
    #[serde(default, deserialize_with = "lenient_text")]
    message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{Bucket, Mode, duration_of, group_token, reset_of};

    #[test]
    fn the_group_token_comes_from_the_providers_own_prefix() {
        assert_eq!(group_token("gemini-weekly").as_deref(), Some("Gemini"));
        assert_eq!(group_token("3p-weekly").as_deref(), Some("3P"));
        assert_eq!(group_token("weekly"), None, "no separator, no family");
        assert_eq!(group_token("-weekly"), None, "an empty prefix names none");
    }

    #[test]
    fn a_label_states_its_own_length_when_it_can() {
        // The panel's words.
        assert_eq!(duration_of("weekly"), Some(604_800));
        assert_eq!(duration_of(" Daily "), Some(86_400));
        assert_eq!(duration_of("five-hour"), Some(18_000));

        // A number with a unit: the form that keeps an unseen window readable.
        assert_eq!(duration_of("5h"), Some(18_000));
        assert_eq!(duration_of("3h"), Some(10_800), "a new short window");
        assert_eq!(duration_of("90m"), Some(5_400));
        assert_eq!(duration_of("2d"), Some(172_800));
        assert_eq!(duration_of("3w"), Some(1_814_400));

        // Nothing a person could not call a length. `monthly` is a calendar fact, and
        // an empty, misspelt or overflowed count invents nothing.
        assert_eq!(duration_of("monthly"), None);
        assert_eq!(duration_of("h"), None);
        assert_eq!(duration_of("5 hours"), None);
        assert_eq!(duration_of("99999999999999999999h"), None);
        assert_eq!(duration_of("0h"), None);
    }

    #[test]
    fn the_zero_instant_is_no_reset_at_all() {
        let stated = Bucket {
            reset_time: Some("2026-11-21T00:00:00Z".to_string()),
            ..Bucket::default()
        };
        let zero = Bucket {
            reset_time: Some("1970-01-01T00:00:00Z".to_string()),
            ..Bucket::default()
        };
        let absent = Bucket::default();

        assert!(reset_of(&stated).is_some());
        assert_eq!(reset_of(&zero), None, "1970 is the absence of a clock");
        assert_eq!(reset_of(&absent), None);
    }

    #[test]
    fn the_mode_is_configured_and_never_guessed() {
        assert_eq!(Mode::resolve(None), Ok(Mode::Command));
        assert_eq!(Mode::resolve(Some("  HTTP ")), Ok(Mode::Http));
        assert_eq!(Mode::resolve(Some("command")), Ok(Mode::Command));

        let error = Mode::resolve(Some("curl")).expect_err("a typo is not a mode");
        assert!(error.message.contains("\"curl\""), "{}", error.message);
        assert!(error.message.contains("command"), "{}", error.message);
    }
}
