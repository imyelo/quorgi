//! What `quorgi accounts` prints: configuration as rows, discovery as candidates.
//!
//! Two shapes live here, both with the same `schema_version` envelope convention as
//! `doctor`: one top-level version number and a list whose rows keep stable keys.
//!
//! `list` describes the accounts already in `config.toml`, in declaration order. A
//! credential is named by its source — an environment variable, a secret key, a file
//! path — never by its value (C24). `options` are keys only: an option's value can be
//! a gateway address, but it can also be a user id, and neither is useful in a list.
//!
//! `discover` describes candidates an adapter can see. A candidate is *information*:
//! this module has no function that writes one, and the CLI has no path from a
//! candidate to an account except an explicit `accounts add` (PRD §4.7).
//!
//! The text shape is for a person at a terminal; `--json` is the contract. Neither
//! ever prints a credential value, because neither is ever handed one.

use serde::Serialize;

use crate::domain::{Account, CredentialKind};

/// The version of the account-list and discovery envelopes this build writes.
pub const SCHEMA_VERSION: u32 = 1;

// --- Listing ------------------------------------------------------------------

/// A credential as a reader can act on it: the kind and the place to look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CredentialView {
    pub kind: &'static str,
    /// Environment variable, secret key or file path; `null` when no credential is read.
    pub source: Option<String>,
}

impl CredentialView {
    pub fn from_account(account: &Account) -> Self {
        Self {
            kind: kind_name(account.credential.kind),
            source: account.credential.name.clone(),
        }
    }

    /// The same shape for a discovered candidate, before it becomes an account.
    pub fn new(kind: CredentialKind, source: Option<String>) -> Self {
        Self {
            kind: kind_name(kind),
            source,
        }
    }
}

fn kind_name(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::Env => "env",
        CredentialKind::Secret => "secret",
        CredentialKind::File => "file",
        CredentialKind::Keychain => "keychain",
        CredentialKind::Managed => "managed",
        CredentialKind::None => "none",
    }
}

/// One configured account, flattened to the fields a list shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountView {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub enabled: bool,
    pub credential: CredentialView,
    /// The keys present in `options`, in the order the config writes them.
    pub options: Vec<String>,
}

impl AccountView {
    pub fn from_account(account: &Account) -> Self {
        Self {
            id: account.id.as_str().to_string(),
            label: account.label.clone(),
            provider: account.provider.as_str().to_string(),
            enabled: account.enabled,
            credential: CredentialView::from_account(account),
            options: account
                .options
                .iter()
                .map(|(key, _)| key.to_string())
                .collect(),
        }
    }
}

#[derive(Debug, Serialize)]
struct ListEnvelope<'a> {
    schema_version: u32,
    accounts: &'a [AccountView],
}

/// `{"schema_version":1,"accounts":[...]}`.
pub fn render_list_json(accounts: &[AccountView]) -> String {
    serde_json::to_string(&ListEnvelope {
        schema_version: SCHEMA_VERSION,
        accounts,
    })
    .expect("the account list holds nothing unserialisable")
}

/// One aligned row per account, in the order the config declares them.
pub fn render_list_text(accounts: &[AccountView]) -> String {
    if accounts.is_empty() {
        return "no accounts configured".to_string();
    }

    let rows: Vec<[String; 6]> = accounts
        .iter()
        .map(|account| {
            [
                account.id.clone(),
                account.label.clone(),
                account.provider.clone(),
                if account.enabled {
                    "enabled"
                } else {
                    "disabled"
                }
                .to_string(),
                credential_text(&account.credential),
                if account.options.is_empty() {
                    "-".to_string()
                } else {
                    account.options.join(",")
                },
            ]
        })
        .collect();

    let headers = ["id", "label", "provider", "state", "credential", "options"];
    let mut widths = headers.map(str::len);
    for row in &rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }

    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push(join_row(&headers.map(str::to_string), &widths));
    for row in &rows {
        lines.push(join_row(row, &widths));
    }
    lines.join("\n")
}

fn join_row(cells: &[String; 6], widths: &[usize; 6]) -> String {
    let mut line = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        line.push_str(cell);
        for _ in cell.chars().count()..widths[index] {
            line.push(' ');
        }
    }
    line.trim_end().to_string()
}

fn credential_text(credential: &CredentialView) -> String {
    match &credential.source {
        Some(source) if credential.kind == "file" => format!("file {source}"),
        Some(source) => format!("{} {source}", credential.kind),
        None => credential.kind.to_string(),
    }
}

// --- Discovery ----------------------------------------------------------------

/// Whether a provider could answer the discovery question at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    /// The adapter looked, and its candidate list may be empty.
    Supported,
    /// The adapter exists but could not be reached; `note` says why.
    Unavailable,
    /// This build has no discovery for that provider.
    Unsupported,
}

/// One `options` key and value a candidate would be added with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OptionView {
    pub key: String,
    pub value: String,
}

/// One account quorgi could add, and whether it already has one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CandidateView {
    pub provider: String,
    /// The path or provider/kind selector the candidate was found at.
    pub source: String,
    /// A slug suggested for `accounts add --id`; the user may choose another.
    pub suggested_id: String,
    pub credential: CredentialView,
    pub options: Vec<OptionView>,
    /// The configured account that already reads this source, if any.
    pub covered_by: Option<String>,
}

/// One provider's answer to `accounts discover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceView {
    pub provider: String,
    pub status: SourceStatus,
    pub note: Option<String>,
    pub candidates: Vec<CandidateView>,
}

#[derive(Debug, Serialize)]
struct DiscoveryEnvelope<'a> {
    schema_version: u32,
    sources: &'a [SourceView],
}

/// `{"schema_version":1,"sources":[...]}`.
pub fn render_discovery_json(sources: &[SourceView]) -> String {
    serde_json::to_string(&DiscoveryEnvelope {
        schema_version: SCHEMA_VERSION,
        sources,
    })
    .expect("the discovery list holds nothing unserialisable")
}

/// One block per provider, then one line per candidate, then a summary that says no
/// account was created.
pub fn render_discovery_text(sources: &[SourceView]) -> String {
    let mut lines = Vec::new();
    let mut total = 0;
    let mut covered = 0;

    for source in sources {
        match source.status {
            SourceStatus::Supported => lines.push(format!("{}: supported", source.provider)),
            SourceStatus::Unavailable => {
                lines.push(format!("{}: unavailable", source.provider));
            }
            SourceStatus::Unsupported => {
                lines.push(format!("{}: unsupported", source.provider));
            }
        }
        if let Some(note) = &source.note {
            lines.push(format!("  {note}"));
        }

        for candidate in &source.candidates {
            total += 1;
            let account = match &candidate.covered_by {
                Some(id) => {
                    covered += 1;
                    format!("configured as {id}")
                }
                None => "new".to_string(),
            };
            let mut line = format!(
                "  {}  credential {}  id {}  {account}",
                candidate.source,
                credential_text(&candidate.credential),
                candidate.suggested_id
            );
            if !candidate.options.is_empty() {
                let options: Vec<String> = candidate
                    .options
                    .iter()
                    .map(|option| format!("{}={}", option.key, option.value))
                    .collect();
                line.push_str(&format!("  options {}", options.join(",")));
            }
            lines.push(line);
        }
    }

    let fresh = total - covered;
    lines.push(format!(
        "{total} candidate(s), {fresh} new, {covered} already configured; nothing was created"
    ));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{AccountView, CredentialView, SCHEMA_VERSION};
    use serde_json::Value;

    fn account(id: &str, enabled: bool) -> AccountView {
        AccountView {
            id: id.to_string(),
            label: id.to_string(),
            provider: "codex".to_string(),
            enabled,
            credential: CredentialView::new(
                crate::domain::CredentialKind::Env,
                Some("CODEX".to_string()),
            ),
            options: vec!["base_url".to_string()],
        }
    }

    #[test]
    fn the_list_envelope_has_one_version_and_ordered_rows() {
        let rendered = super::render_list_json(&[account("one", true), account("two", false)]);
        let value: Value = serde_json::from_str(&rendered).expect("json");

        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["accounts"][0]["id"], "one");
        assert_eq!(value["accounts"][1]["enabled"], false);
        assert_eq!(value["accounts"][0]["credential"]["kind"], "env");
        assert_eq!(value["accounts"][0]["credential"]["source"], "CODEX");
        assert_eq!(value["accounts"][0]["options"][0], "base_url");
    }

    #[test]
    fn the_discovery_envelope_names_every_provider_including_the_unsupported_ones() {
        let sources = vec![
            super::SourceView {
                provider: "codex".to_string(),
                status: super::SourceStatus::Supported,
                note: None,
                candidates: vec![super::CandidateView {
                    provider: "codex".to_string(),
                    source: "/home/u/.codex/auth.json".to_string(),
                    suggested_id: "codex".to_string(),
                    credential: CredentialView::new(
                        crate::domain::CredentialKind::File,
                        Some("/home/u/.codex/auth.json".to_string()),
                    ),
                    options: Vec::new(),
                    covered_by: Some("codex-work".to_string()),
                }],
            },
            super::SourceView {
                provider: "zai".to_string(),
                status: super::SourceStatus::Unsupported,
                note: Some("discovery is not supported by this build".to_string()),
                candidates: Vec::new(),
            },
        ];

        let value: Value =
            serde_json::from_str(&super::render_discovery_json(&sources)).expect("json");

        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["sources"][0]["status"], "supported");
        assert_eq!(
            value["sources"][0]["candidates"][0]["covered_by"],
            "codex-work"
        );
        assert_eq!(value["sources"][1]["status"], "unsupported");
        assert_eq!(
            value["sources"][1]["note"],
            "discovery is not supported by this build"
        );
    }

    #[test]
    fn the_text_shape_says_nothing_was_created() {
        let rendered = super::render_discovery_text(&[super::SourceView {
            provider: "codex".to_string(),
            status: super::SourceStatus::Supported,
            note: None,
            candidates: Vec::new(),
        }]);

        assert!(rendered.contains("codex: supported"), "{rendered}");
        assert!(rendered.contains("nothing was created"), "{rendered}");
    }
}
