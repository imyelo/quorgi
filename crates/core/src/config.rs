//! Reads and validates `config.toml`.
//!
//! The file is hand written and quorgi only ever reads it. Every diagnostic names
//! the file, the line and the field, and never echoes the document: a config can
//! mention credential paths, and those must not reach a terminal or a log.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use toml_edit::{Document, Item, Table, Value};

use crate::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId};

/// A byte range in the config text, kept `Copy` so it can be passed around freely.
type Span = Option<(usize, usize)>;

fn span_of_table(table: &Table) -> Span {
    table.span().map(|span| (span.start, span.end))
}

/// The accounts declared in `config.toml`, in declaration order.
///
/// Array order is the output order; there is no `order` field by design.
#[derive(Debug, Clone, Default)]
pub struct Config {
    pub accounts: Vec<Account>,
    /// Settings that apply to every account of one provider, keyed by provider id.
    pub providers: BTreeMap<String, ProviderConfig>,
}

/// Overrides for the coordination defaults a provider's adapter ships with.
///
/// A field left out keeps the adapter's default, so an empty section changes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderConfig {
    pub min_interval_secs: Option<u64>,
    pub ttl_secs: Option<u64>,
}

/// Failure to obtain a usable config.
#[derive(Debug)]
pub enum LoadError {
    /// The file is there but cannot be read.
    Io { path: PathBuf, detail: String },
    /// The file is readable but not a valid config.
    Invalid(ConfigError),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, detail } => write!(
                formatter,
                "cannot read config\n  path: {}\n  detail: {detail}",
                path.display()
            ),
            Self::Invalid(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for LoadError {}

/// A config that is readable but wrong, located precisely enough to fix it.
#[derive(Debug)]
pub struct ConfigError {
    pub path: PathBuf,
    pub line: usize,
    /// Dotted field path, or `<toml syntax>` when the file does not parse.
    pub field: String,
    pub detail: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "invalid config\n  path: {}\n  line: {}\n  field: {}\n  detail: {}",
            self.path.display(),
            self.line,
            self.field,
            self.detail
        )
    }
}

impl std::error::Error for ConfigError {}

/// Reads `config.toml`.
///
/// `Ok(None)` means there is no config at all, which is not an error: quorgi still
/// runs, with no accounts. `known_providers` is supplied by the provider crate so
/// this crate never has to know which providers exist.
pub fn load(path: &Path, known_providers: &[&str]) -> Result<Option<Config>, LoadError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(LoadError::Io {
                path: path.to_path_buf(),
                detail: error.to_string(),
            });
        }
    };

    parse(&text, path, known_providers)
        .map(Some)
        .map_err(LoadError::Invalid)
}

/// Parses and validates config text that has already been read.
pub fn parse(text: &str, path: &Path, known_providers: &[&str]) -> Result<Config, ConfigError> {
    // `Document` keeps byte spans, which `DocumentMut` drops; without them no
    // diagnostic could name a line.
    let document: Document<String> =
        Document::parse(text.to_owned()).map_err(|error: toml_edit::TomlError| {
            let offset = error.span().map(|span| span.start).unwrap_or(0);
            ConfigError {
                path: path.to_path_buf(),
                line: line_of(text, offset),
                field: "<toml syntax>".to_string(),
                detail: error.message().to_string(),
            }
        })?;

    let Some(item) = document.as_table().get("accounts") else {
        return Ok(Config {
            accounts: Vec::new(),
            providers: parse_providers(text, path, &document)?,
        });
    };

    let Some(tables) = item.as_array_of_tables() else {
        return Err(invalid(
            text,
            path,
            "accounts",
            item_span(item),
            "expected an array of tables (`[[accounts]]`)",
        ));
    };

    let mut accounts = Vec::with_capacity(tables.len());
    for (index, table) in tables.iter().enumerate() {
        accounts.push(parse_account(text, path, table, index, known_providers)?);
    }

    Ok(Config {
        accounts,
        providers: parse_providers(text, path, &document)?,
    })
}

/// Parses `[providers.<id>]` sections. Absent sections, and absent fields inside
/// them, mean "use the adapter's defaults".
fn parse_providers(
    text: &str,
    path: &Path,
    document: &Document<String>,
) -> Result<BTreeMap<String, ProviderConfig>, ConfigError> {
    let mut providers = BTreeMap::new();

    let Some(item) = document.as_table().get("providers") else {
        return Ok(providers);
    };
    let Some(tables) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            "providers",
            item_span(item),
            "expected a table of provider settings (`[providers.<id>]`)",
        ));
    };

    for (provider, value) in tables.iter() {
        let field = format!("providers.{provider}");
        let Some(settings) = to_table(value) else {
            return Err(invalid(
                text,
                path,
                &field,
                item_span(value),
                "expected a table with `min_interval_secs` and `ttl_secs`",
            ));
        };

        let mut parsed = ProviderConfig::default();
        for (key, setting) in settings.iter() {
            let name = format!("{field}.{key}");
            match key {
                "min_interval_secs" => {
                    parsed.min_interval_secs = Some(seconds(text, path, &name, setting)?);
                }
                "ttl_secs" => parsed.ttl_secs = Some(seconds(text, path, &name, setting)?),
                other => {
                    return Err(invalid(
                        text,
                        path,
                        &name,
                        item_span(setting),
                        format!(
                            "unknown setting \"{other}\"; expected min_interval_secs or ttl_secs"
                        ),
                    ));
                }
            }
        }

        providers.insert(provider.to_string(), parsed);
    }

    Ok(providers)
}

/// Reads a whole, non-negative number of seconds.
fn seconds(text: &str, path: &Path, field: &str, item: &Item) -> Result<u64, ConfigError> {
    let span = item_span(item);
    let Some(value) = item.as_integer() else {
        return Err(invalid(
            text,
            path,
            field,
            span,
            "expected a whole number of seconds",
        ));
    };

    u64::try_from(value).map_err(|_| invalid(text, path, field, span, "must not be negative"))
}

fn parse_account(
    text: &str,
    path: &Path,
    table: &Table,
    index: usize,
    known_providers: &[&str],
) -> Result<Account, ConfigError> {
    let table_span = span_of_table(table);
    let field = |name: &str| format!("accounts[{index}].{name}");

    let id = required_str(text, path, &field("id"), table.get("id"), table_span)?;
    let provider = required_str(
        text,
        path,
        &field("provider"),
        table.get("provider"),
        table_span,
    )?;

    if !known_providers.contains(&provider.as_str()) {
        let span = table.get("provider").and_then(item_span).or(table_span);
        return Err(invalid(
            text,
            path,
            &field("provider"),
            span,
            format!(
                "unknown provider id \"{provider}\"; known providers: {}",
                known_providers.join(", ")
            ),
        ));
    }

    let label = match table.get("label") {
        Some(item) => match item.as_str() {
            Some(label) => label.to_string(),
            None => {
                return Err(invalid(
                    text,
                    path,
                    &field("label"),
                    item_span(item).or(table_span),
                    "expected a string",
                ));
            }
        },
        None => id.clone(),
    };

    let enabled = match table.get("enabled") {
        Some(item) => match item.as_bool() {
            Some(enabled) => enabled,
            None => {
                return Err(invalid(
                    text,
                    path,
                    &field("enabled"),
                    item_span(item).or(table_span),
                    "expected a boolean",
                ));
            }
        },
        None => true,
    };

    let options = match table.get("options") {
        Some(item) => match to_table(item) {
            Some(options) => options,
            None => {
                return Err(invalid(
                    text,
                    path,
                    &field("options"),
                    item_span(item).or(table_span),
                    "expected a table",
                ));
            }
        },
        None => Table::new(),
    };

    let credential = parse_credential(text, path, table, index, table_span)?;

    Ok(Account {
        id: AccountId::new(id),
        provider: ProviderId::new(provider),
        label,
        credential,
        options,
        enabled,
    })
}

fn parse_credential(
    text: &str,
    path: &Path,
    table: &Table,
    index: usize,
    table_span: Span,
) -> Result<CredentialRef, ConfigError> {
    let field = |name: &str| format!("accounts[{index}].credential.{name}");

    let Some(item) = table.get("credential") else {
        return Ok(CredentialRef {
            kind: CredentialKind::None,
            name: None,
        });
    };

    let span = item_span(item).or(table_span);
    let Some(credential) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            &format!("accounts[{index}].credential"),
            span,
            "expected a table with `kind` and `name`",
        ));
    };

    let kind_text = required_str(text, path, &field("kind"), credential.get("kind"), span)?;
    let kind = match kind_text.as_str() {
        "env" => CredentialKind::Env,
        "secret" => CredentialKind::Secret,
        "file" => CredentialKind::File,
        "none" => CredentialKind::None,
        other => {
            let kind_span = credential.get("kind").and_then(item_span).or(span);
            return Err(invalid(
                text,
                path,
                &field("kind"),
                kind_span,
                format!(
                    "unknown credential kind \"{other}\"; expected one of: env, secret, file, none"
                ),
            ));
        }
    };

    if kind == CredentialKind::None {
        return Ok(CredentialRef { kind, name: None });
    }

    let name = match credential.get("name").and_then(Item::as_str) {
        Some(name) if !name.trim().is_empty() => name.to_string(),
        _ => {
            let name_span = credential.get("name").and_then(item_span).or(span);
            return Err(invalid(
                text,
                path,
                &field("name"),
                name_span,
                format!("required when kind = \"{kind_text}\""),
            ));
        }
    };

    Ok(CredentialRef {
        kind,
        name: Some(name),
    })
}

fn required_str(
    text: &str,
    path: &Path,
    field: &str,
    item: Option<&Item>,
    fallback: Span,
) -> Result<String, ConfigError> {
    let span = item.and_then(item_span).or(fallback);
    let Some(item) = item else {
        return Err(invalid(
            text,
            path,
            field,
            span,
            "missing; expected a string",
        ));
    };

    match item.as_str() {
        Some(value) if !value.trim().is_empty() => Ok(value.to_string()),
        Some(_) => Err(invalid(text, path, field, span, "must not be empty")),
        None => Err(invalid(text, path, field, span, "expected a string")),
    }
}

fn to_table(item: &Item) -> Option<Table> {
    match item {
        Item::Table(table) => Some(table.clone()),
        Item::Value(Value::InlineTable(inline)) => Some(inline.clone().into_table()),
        _ => None,
    }
}

fn item_span(item: &Item) -> Span {
    let span = match item {
        Item::Value(value) => value.span(),
        Item::Table(table) => table.span(),
        Item::ArrayOfTables(tables) => tables.span(),
        Item::None => None,
    };
    span.map(|span| (span.start, span.end))
}

fn invalid(
    text: &str,
    path: &Path,
    field: &str,
    span: Span,
    detail: impl Into<String>,
) -> ConfigError {
    ConfigError {
        path: path.to_path_buf(),
        line: span.map_or(1, |span| line_of(text, span.0)),
        field: field.to_string(),
        detail: detail.into(),
    }
}

fn line_of(text: &str, offset: usize) -> usize {
    let limit = offset.min(text.len());
    1 + text.as_bytes()[..limit]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{load, parse};
    use crate::config::ProviderConfig;
    use crate::domain::CredentialKind;

    const PATH: &str = "/tmp/quorgi-test/config.toml";
    const PROVIDERS: &[&str] = &["codex"];

    fn config_path() -> &'static Path {
        Path::new(PATH)
    }

    #[test]
    fn accounts_keep_their_declaration_order() {
        let text = r#"
[[accounts]]
id = "codex-work"
provider = "codex"

[[accounts]]
id = "codex-home"
provider = "codex"
"#;

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");
        let ids: Vec<&str> = config
            .accounts
            .iter()
            .map(|account| account.id.as_str())
            .collect();

        assert_eq!(ids, ["codex-work", "codex-home"]);
    }

    #[test]
    fn omitted_fields_fall_back_to_their_defaults() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");
        let account = &config.accounts[0];

        assert_eq!(account.label, "codex-work");
        assert!(account.enabled);
        assert_eq!(account.credential.kind, CredentialKind::None);
        assert_eq!(account.credential.name, None);
        assert!(account.options.is_empty());
    }

    #[test]
    fn all_four_credential_kinds_parse() {
        let text = r#"
[[accounts]]
id = "a"
provider = "codex"
credential = { kind = "env", name = "CODEX_TOKEN" }

[[accounts]]
id = "b"
provider = "codex"
credential = { kind = "secret", name = "codex-work" }

[[accounts]]
id = "c"
provider = "codex"
credential = { kind = "file", name = "/tmp/auth.json" }

[[accounts]]
id = "d"
provider = "codex"
credential = { kind = "none" }
"#;

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");
        let kinds: Vec<CredentialKind> = config
            .accounts
            .iter()
            .map(|account| account.credential.kind)
            .collect();

        assert_eq!(
            kinds,
            [
                CredentialKind::Env,
                CredentialKind::Secret,
                CredentialKind::File,
                CredentialKind::None,
            ]
        );
        assert_eq!(
            config.accounts[2].credential.name.as_deref(),
            Some("/tmp/auth.json")
        );
    }

    #[test]
    fn a_disabled_account_is_kept_as_written() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\nenabled = false\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.accounts.len(), 1);
        assert!(!config.accounts[0].enabled);
    }

    #[test]
    fn an_unknown_provider_names_the_field_the_value_and_the_line() {
        let text = "[[accounts]]\nid = \"glm-work\"\nprovider = \"zai\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown provider");

        assert_eq!(error.line, 3);
        assert_eq!(error.field, "accounts[0].provider");
        assert!(error.detail.contains("zai"), "{}", error.detail);
        assert_eq!(error.path, config_path());
    }

    #[test]
    fn a_file_credential_without_a_name_names_the_field_and_the_line() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\ncredential = { kind = \"file\" }\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("missing credential name");

        assert_eq!(error.line, 4);
        assert_eq!(error.field, "accounts[0].credential.name");
        assert!(error.detail.contains("file"), "{}", error.detail);
    }

    #[test]
    fn an_unknown_credential_kind_is_rejected() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\ncredential = { kind = \"keyring\" }\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown kind");

        assert_eq!(error.line, 4);
        assert_eq!(error.field, "accounts[0].credential.kind");
        assert!(error.detail.contains("keyring"), "{}", error.detail);
    }

    #[test]
    fn a_missing_account_id_names_the_field() {
        let text = "[[accounts]]\nprovider = \"codex\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("missing id");

        assert_eq!(error.field, "accounts[0].id");
        assert_eq!(error.line, 1);
    }

    #[test]
    fn a_syntax_error_reports_the_line_without_echoing_the_document() {
        let text = concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "credential = { kind = \"file\", name = \"/tmp/secret-marker\" }\n",
            "enabled = \n",
        );

        let error = parse(text, config_path(), PROVIDERS).expect_err("syntax error");
        let rendered = error.to_string();

        assert_eq!(error.line, 4);
        assert_eq!(error.field, "<toml syntax>");
        assert!(!rendered.contains("secret-marker"), "{rendered}");
        assert!(!rendered.contains("codex-work"), "{rendered}");
    }

    #[test]
    fn a_config_without_accounts_is_empty_not_invalid() {
        let config = parse("# nothing here yet\n", config_path(), PROVIDERS).expect("valid config");

        assert!(config.accounts.is_empty());
    }

    #[test]
    fn a_missing_file_is_reported_as_absent() {
        let home = tempfile::TempDir::new().expect("temp dir");

        let loaded = load(&home.path().join("config.toml"), PROVIDERS).expect("no error");

        assert!(loaded.is_none());
    }

    #[test]
    fn options_are_carried_verbatim() {
        let text = r#"
[[accounts]]
id = "codex-work"
provider = "codex"
options = { base_url = "https://relay.example.com" }
"#;

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(
            config.accounts[0]
                .options
                .get("base_url")
                .and_then(|item| item.as_str()),
            Some("https://relay.example.com")
        );
    }

    #[test]
    fn provider_settings_are_read_per_provider() {
        let text = r#"
[[accounts]]
id = "codex-work"
provider = "codex"

[providers.codex]
min_interval_secs = 900
ttl_secs = 60
"#;

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(
            config.providers.get("codex"),
            Some(&ProviderConfig {
                min_interval_secs: Some(900),
                ttl_secs: Some(60),
            })
        );
    }

    #[test]
    fn a_provider_section_may_override_one_setting_only() {
        let text = "[providers.codex]\nttl_secs = 900\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(
            config.providers.get("codex"),
            Some(&ProviderConfig {
                min_interval_secs: None,
                ttl_secs: Some(900),
            })
        );
    }

    #[test]
    fn no_provider_sections_means_no_overrides() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert!(config.providers.is_empty());
    }

    #[test]
    fn an_unknown_provider_setting_names_the_field_and_the_line() {
        let text = "[providers.codex]\nmin_interval_secs = 60\ninterval_secs = 60\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown setting");

        assert_eq!(error.field, "providers.codex.interval_secs");
        assert_eq!(error.line, 3);
        assert!(
            error.detail.contains("min_interval_secs") && error.detail.contains("ttl_secs"),
            "{}",
            error.detail
        );
    }

    #[test]
    fn a_non_integer_provider_setting_is_rejected() {
        let text = "[providers.codex]\nttl_secs = \"five minutes\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("wrong type");

        assert_eq!(error.field, "providers.codex.ttl_secs");
        assert_eq!(error.line, 2);
    }

    #[test]
    fn a_negative_provider_setting_is_rejected() {
        let text = "[providers.codex]\nmin_interval_secs = -1\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("negative seconds");

        assert_eq!(error.field, "providers.codex.min_interval_secs");
        assert!(error.detail.contains("negative"), "{}", error.detail);
    }
}
