//! Account discovery: the candidates an adapter can see, and nothing else.
//!
//! Discovery answers "where on this machine is a credential I could read?", never
//! "please make an account". No function here writes a file, and the CLI turns a
//! candidate into configuration only when a person runs `accounts add` (PRD §4.7).
//!
//! Four providers can answer in this build:
//!
//! - **codex** enumerates `CODEX_HOME` and `~/.codex`, looks for `auth.json` in each,
//!   canonicalises the path and keeps one candidate per distinct file. Canonicalising
//!   first is what prevents a symlinked `CODEX_HOME` and the default home from
//!   becoming two accounts that read the same token.
//! - **magpie** asks the local service once for its upstream list and offers one
//!   candidate per `provider/kind`. The request is allowed because `discover` is an
//!   explicit command: the tab bar remains the product's only *implicit* query (C1).
//!   A service that is not running is a per-source `unavailable` note, not an error.
//! - **qianwen** reports one keychain candidate when the official CLI's `~/.qianwen`
//!   directory exists. It does not read the keychain entry; the candidate names the
//!   `qianwen-cli/cli_credentials` item for the user to confirm.
//! - **pen** enumerates the two session files pen.dev writes under `~/.pencil`: the
//!   desktop app's and the one `pen login` leaves behind. The `PEN_CLI_KEY`
//!   environment variable is a third source the documentation names, but only the two
//!   files are offered: a developer key is unproven against the endpoint this adapter
//!   reads, and a candidate that cannot answer is worse than none.
//! - **antigravity** reports one keychain candidate when the `agy` CLI's
//!   `~/.gemini/antigravity-cli` directory exists. Like qianwen, it does not read the
//!   keychain entry: the candidate names `gemini/antigravity` for the user to confirm.
//!
//! Every other registered provider answers [`Availability::Unsupported`], so the
//! command says "not in this build" instead of staying silent.
//!
//! The local magpie address defaults to the adapter's loopback endpoint. A command
//! can pass another one through [`Context::magpie_base_url`]; the CLI reads it from
//! `QUORGI_MAGPIE_URL`, which is how a test reaches its own stub without binding the
//! default port.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use quorgi_core::domain::CredentialKind;
use quorgi_core::normalise::slug;
use quorgi_core::redact::Redactor;

use crate::common::{endpoint_url, lenient_text};
use crate::http::{HttpClient, HttpError, HttpRequest, USER_AGENT};
use crate::{antigravity, codex, magpie, pen, qianwen};

/// Everything discovery can look at. Nothing here is used to write.
pub struct Context<'a> {
    pub http: &'a dyn HttpClient,
    /// `$HOME`, the root of the default `~/.codex` candidate.
    pub home: Option<&'a Path>,
    /// `$CODEX_HOME`, an explicit Codex home.
    pub codex_home: Option<&'a Path>,
    /// Where the local magpie service listens.
    pub magpie_base_url: &'a str,
}

/// Whether a provider's discovery ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// It ran; the candidate list may still be empty.
    Supported,
    /// This build has no discovery for the provider.
    Unsupported,
    /// The provider's source could not be reached; the note says why.
    Unavailable(String),
}

/// One account that could be added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub provider: &'static str,
    /// The file path or `provider/kind` selector the candidate was found at.
    pub source: String,
    pub suggested_id: String,
    pub credential_kind: CredentialKind,
    pub credential_name: Option<String>,
    /// Options the account needs to work, such as magpie's `upstream`.
    pub options: Vec<(String, String)>,
}

/// One provider's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub provider: &'static str,
    pub availability: Availability,
    pub candidates: Vec<Candidate>,
}

/// Asks one registered provider. The caller supplies the registry order, so a
/// provider this function does not know is reported as unsupported rather than
/// dropped from the output.
pub fn discover(provider: &'static str, ctx: &Context<'_>) -> Report {
    match provider {
        codex::ID => codex_homes(ctx),
        magpie::ID => magpie_upstreams(ctx),
        qianwen::ID => qianwen_cli(ctx),
        pen::ID => pen_sessions(ctx),
        antigravity::ID => antigravity_cli(ctx),
        _ => Report {
            provider,
            availability: Availability::Unsupported,
            candidates: Vec::new(),
        },
    }
}

fn report(provider: &'static str, candidates: Vec<Candidate>) -> Report {
    Report {
        provider,
        availability: Availability::Supported,
        candidates,
    }
}

fn unavailable(provider: &'static str, note: String) -> Report {
    Report {
        provider,
        availability: Availability::Unavailable(note),
        candidates: Vec::new(),
    }
}

// --- codex --------------------------------------------------------------------

/// One candidate per distinct `auth.json`, in `CODEX_HOME` then `~/.codex` order.
fn codex_homes(ctx: &Context<'_>) -> Report {
    let mut homes: Vec<PathBuf> = Vec::new();
    if let Some(path) = ctx.codex_home {
        homes.push(path.to_path_buf());
    }
    if let Some(home) = ctx.home {
        homes.push(home.join(".codex"));
    }

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut candidates = Vec::new();

    for home in homes {
        let auth = home.join("auth.json");
        let Ok(canonical) = std::fs::canonicalize(&auth) else {
            continue;
        };
        if !canonical.is_file() || !seen.insert(canonical.clone()) {
            continue;
        }

        let source = canonical.display().to_string();
        candidates.push(Candidate {
            provider: codex::ID,
            source: source.clone(),
            suggested_id: codex_id(&home),
            credential_kind: CredentialKind::File,
            credential_name: Some(source),
            options: Vec::new(),
        });
    }

    report(codex::ID, candidates)
}

/// A slug for the home: `~/.codex` becomes `codex`, an explicit `codex-work`
/// directory becomes `codex-codex-work`. The user can always choose another id.
fn codex_id(home: &Path) -> String {
    let name = home
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let slug = slug(name);
    if slug.is_empty() || slug == codex::ID {
        codex::ID.to_string()
    } else {
        format!("{}-{slug}", codex::ID)
    }
}

// --- pen ----------------------------------------------------------------------

/// One candidate per session file pen.dev has written, desktop first.
///
/// The desktop file holds `{email, token, lastOnlineAt}`; the CLI's is documented only
/// as a session token, so its field names are unverified here. Both are read, never
/// written. The backend tells the two clients apart by which file the token came from,
/// which is why they are two candidates and not one: the same account can be signed in
/// twice, and a person who uses both clients should see both.
fn pen_sessions(ctx: &Context<'_>) -> Report {
    let Some(home) = ctx.home else {
        return report(pen::ID, Vec::new());
    };
    let directory = home.join(".pencil");

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut candidates = Vec::new();

    for file in ["session-desktop.json", "session-cli.json"] {
        let Ok(canonical) = std::fs::canonicalize(directory.join(file)) else {
            continue;
        };
        if !canonical.is_file() || !seen.insert(canonical.clone()) {
            continue;
        }

        let source = canonical.display().to_string();
        candidates.push(Candidate {
            provider: pen::ID,
            source: source.clone(),
            suggested_id: pen_id(file),
            credential_kind: CredentialKind::File,
            credential_name: Some(source),
            options: Vec::new(),
        });
    }

    report(pen::ID, candidates)
}

/// `pen` for the desktop app's session, `pen-cli` for the one the CLI writes.
fn pen_id(file: &str) -> String {
    match file {
        "session-cli.json" => format!("{}-cli", pen::ID),
        _ => pen::ID.to_string(),
    }
}

// --- qianwen -----------------------------------------------------------------

/// The official CLI keeps its login under `~/.qianwen` and its credential in the
/// OS keychain. The directory is the signal; reading the entry is a separate,
/// explicit step, so discovery can offer it without touching the secret.
fn qianwen_cli(ctx: &Context<'_>) -> Report {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = ctx;
        return unavailable(
            qianwen::ID,
            "keychain credentials are not supported on this platform; use `quorgi auth login`"
                .to_string(),
        );
    }

    let Some(home) = ctx.home else {
        return report(qianwen::ID, Vec::new());
    };
    let directory = home.join(".qianwen");
    if !directory.is_dir() {
        return report(qianwen::ID, Vec::new());
    }

    report(
        qianwen::ID,
        vec![Candidate {
            provider: qianwen::ID,
            source: format!(
                "{} (keychain qianwen-cli/cli_credentials)",
                directory.display()
            ),
            suggested_id: "qianwen-personal".to_string(),
            credential_kind: CredentialKind::Keychain,
            credential_name: Some("qianwen-cli/cli_credentials".to_string()),
            options: Vec::new(),
        }],
    )
}

// --- antigravity --------------------------------------------------------------

/// One keychain candidate when the `agy` CLI has a config directory.
///
/// The CLI writes its OAuth token to `gemini/antigravity`; its config directory is the
/// evidence that it has run and logged in. Discovery names the item and does not read
/// it, so an account is never created by looking.
fn antigravity_cli(ctx: &Context<'_>) -> Report {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = ctx;
        return unavailable(
            antigravity::ID,
            "keychain credentials are not supported on this platform".to_string(),
        );
    }

    let Some(home) = ctx.home else {
        return report(antigravity::ID, Vec::new());
    };
    let directory = home.join(".gemini").join("antigravity-cli");
    if !directory.is_dir() {
        return report(antigravity::ID, Vec::new());
    }

    report(
        antigravity::ID,
        vec![Candidate {
            provider: antigravity::ID,
            source: format!("{} (keychain gemini/antigravity)", directory.display()),
            suggested_id: antigravity::ID.to_string(),
            credential_kind: CredentialKind::Keychain,
            credential_name: Some("gemini/antigravity".to_string()),
            options: Vec::new(),
        }],
    )
}

// --- magpie -------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct QuotaList {
    #[serde(default)]
    data: Option<Vec<Upstream>>,
}

#[derive(Debug, Default, Deserialize)]
struct Upstream {
    #[serde(default, deserialize_with = "lenient_text")]
    provider: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    kind: Option<String>,
}

/// One GET, then one candidate per distinct upstream the service reported.
fn magpie_upstreams(ctx: &Context<'_>) -> Report {
    let url = endpoint_url(ctx.magpie_base_url, magpie::QUOTAS_PATH);
    let request = HttpRequest::get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = match ctx.http.execute(&request) {
        Ok(response) => response,
        Err(error) => return unavailable(magpie::ID, describe(&error, &url)),
    };

    if !(200..300).contains(&response.status) {
        return unavailable(
            magpie::ID,
            format!(
                "the magpie service at {url} answered HTTP {}; its upstream list is unavailable",
                response.status
            ),
        );
    }

    let Ok(list) = serde_json::from_slice::<QuotaList>(&response.body) else {
        return unavailable(
            magpie::ID,
            format!(
                "the magpie service at {url} answered with a body that is not the documented upstream list"
            ),
        );
    };
    let Some(upstreams) = list.data else {
        return unavailable(
            magpie::ID,
            format!("the magpie service at {url} answered without a list of upstreams"),
        );
    };

    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates = Vec::new();
    for upstream in upstreams {
        let (Some(provider), Some(kind)) = (upstream.provider, upstream.kind) else {
            continue;
        };
        let provider = provider.trim();
        let kind = kind.trim();
        if provider.is_empty() || kind.is_empty() {
            continue;
        }

        let selector = format!("{provider}/{kind}");
        if !seen.insert(selector.clone()) {
            continue;
        }

        candidates.push(Candidate {
            provider: magpie::ID,
            source: selector.clone(),
            suggested_id: format!("{}-{}", magpie::ID, slug(&selector)),
            credential_kind: CredentialKind::None,
            credential_name: None,
            options: vec![
                ("upstream".to_string(), selector),
                ("base_url".to_string(), ctx.magpie_base_url.to_string()),
            ],
        });
    }

    report(magpie::ID, candidates)
}

/// Why the service did not answer, in the terms its user can act on.
fn describe(error: &HttpError, url: &str) -> String {
    match error {
        HttpError::Timeout => format!("the magpie service at {url} did not answer in time"),
        HttpError::Transport(detail) => format!(
            "the magpie service is not running or not reachable at {url}: {}",
            Redactor::new().redact(detail)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::codex_id;
    use std::path::Path;

    #[test]
    fn the_default_codex_home_is_the_plain_provider_id() {
        assert_eq!(codex_id(Path::new("/home/someone/.codex")), "codex");
    }

    #[test]
    fn a_named_codex_home_keeps_its_name_after_the_provider() {
        assert_eq!(
            codex_id(Path::new("/home/someone/codex-work")),
            "codex-codex-work"
        );
    }
}
