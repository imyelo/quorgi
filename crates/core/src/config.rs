//! Reads, validates and atomically writes `config.toml`.
//!
//! The file can be hand written or edited through settings. Every diagnostic names
//! the file, the line and the field, and never echoes the document: a config can
//! mention credential paths, and those must not reach a terminal or a log.

use std::collections::BTreeMap;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use toml_edit::{ArrayOfTables, Document, DocumentMut, InlineTable, Item, Table, Value, value};

use crate::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId};
use crate::precondition::{PreconditionConfig, PublicIpConfig};

/// Serializes configuration writers across atomic file replacements.
///
/// The lock is a stable sibling of the configuration, so renaming the document
/// does not release it or let a second writer lock an obsolete inode.
pub struct ConfigLock {
    _held: crate::lock::FileLock,
}

impl ConfigLock {
    pub fn acquire(path: &Path, timeout: Duration) -> io::Result<Option<Self>> {
        let lock_path = path.with_extension("lock");
        crate::lock::FileLock::acquire(&lock_path, timeout, &crate::clock::SystemClock)
            .map(|held| held.map(|held| Self { _held: held }))
    }
}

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
    /// How the tab bar line is built.
    pub tabbar: TabbarConfig,
    /// Whether balances are shown in their own currency or in one target currency.
    pub display: DisplayConfig,
    /// The size of the popup herdr opens for `quorgi pane`.
    pub pane: PaneConfig,
    /// Conditions a refresh must meet before any provider is asked.
    ///
    /// `None` is the feature off: every refresh runs as it always did. An absent
    /// section, rather than an empty one, is what turns it off.
    pub precondition: Option<PreconditionConfig>,
}

/// `[pane]`: the popup size and the key that opens it.
///
/// Every key is optional; absent means the value `setup` writes by default. An absent
/// `height` means `quorgi open` measures the accounts on disk and asks Herdr to fit the
/// popup to them; 29 is only the fallback for a config that cannot load. An explicit
/// `height` is honored as written. A width here overrides the manifest, and a key
/// overrides the keybinding, so a person edits quorgi's config instead of the generated
/// files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneConfig {
    pub width: Option<PaneSize>,
    pub height: Option<PaneSize>,
    /// The key Herdr binds to `quorgi.open`, such as `prefix+u`.
    pub key: Option<String>,
}

/// A popup dimension: cells, or a percentage of the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneSize {
    /// A number of cells. Herdr reads a bare number as cells.
    Cells(u16),
    /// A percentage kept as the user wrote it, such as `"80%"`.
    Percent(String),
}

/// `[display]`: an optional target currency and the manual rates to reach it.
///
/// Both keys are optional and absent means "show balances in the currency the
/// provider stated", which is what every surface did before this section existed.
/// Rates are not fetched: v1 is offline, so the numbers are the user's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayConfig {
    /// The currency every balance is converted to, as an uppercase code.
    pub currency: Option<String>,
    /// Units of `currency` one unit of the key currency buys, keyed by source code.
    pub rate: BTreeMap<String, f64>,
}

impl DisplayConfig {
    /// The conversion to use for a balance in `source`, if one is configured.
    ///
    /// `None` covers both "no target currency configured" and "the balance already
    /// is in the target currency"; the caller only needs to know whether to convert.
    /// A rate is looked up in the source currency, so `rate = { USD = 7.1 }` means
    /// one dollar is worth 7.1 units of `currency`.
    pub fn conversion(&self, source: &str) -> Option<(&str, f64)> {
        let target = self.currency.as_deref()?;
        if target == source {
            return None;
        }
        self.rate.get(source).map(|rate| (target, *rate))
    }
}

/// The format a tab bar line uses when `[tabbar] format` is not written.
pub const DEFAULT_TABBAR_FORMAT: &str = "{short} {lefts[0]}";

/// How the one-line tab bar is built: which accounts, in what shape, how wide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabbarConfig {
    /// The accounts to show, in this order. `None` means every enabled account, in
    /// declaration order.
    pub accounts: Option<Vec<String>>,
    /// The template most accounts get, with `{token}` placeholders.
    pub default_format: String,
    /// One template per account id, winning over `default_format`.
    ///
    /// Whether an account's plan or its wallet is the reading that means something is a
    /// fact about how the person uses the account, not something a snapshot states, so
    /// it is written here: a plan account asks for its cycles, a prepaid one for its
    /// money, and the default covers everything else.
    pub formats: BTreeMap<String, String>,
    /// How many accounts the line may show.
    pub max_accounts: usize,
    /// The widest line, in display columns, the caller is willing to spend.
    pub budget_cells: usize,
    /// Whether a stale snapshot is marked with `~`.
    pub show_stale: bool,
    /// Whether a stale or never-observed account starts a detached refresh.
    ///
    /// This is the tab bar's only implicit query, and the only switch that stops it:
    /// off means the command reads files and nothing else, exactly as it did before
    /// the refresh existed.
    pub trigger_refresh: bool,
}

impl Default for TabbarConfig {
    fn default() -> Self {
        Self {
            accounts: None,
            default_format: DEFAULT_TABBAR_FORMAT.to_string(),
            formats: BTreeMap::new(),
            max_accounts: 2,
            budget_cells: 32,
            show_stale: true,
            trigger_refresh: true,
        }
    }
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

/// A field the config carries that this build never reads, at the line it was written.
///
/// This is not a validation failure: what the parser rejects is already an error.
/// What remains is text no code consumes — a misspelled `enabled`, an option from
/// another version — which is otherwise silent, and silence is what makes a typo cost
/// an afternoon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownField {
    pub line: usize,
    pub field: String,
}

/// Lists the fields this build ignores in a config [`parse`] already accepted.
///
/// `known_options` answers which `options` keys one provider reads; the provider crate
/// owns that vocabulary, so this crate never has to know which adapters exist.
/// Text the parser rejects yields an empty list: there is nothing to enumerate in a
/// document that does not parse, and the caller has already reported why.
pub fn unknown_fields(
    text: &str,
    known_providers: &[&str],
    known_options: impl Fn(&str) -> &'static [&'static str],
) -> Vec<UnknownField> {
    let Ok(document) = Document::<String>::parse(text.to_owned()) else {
        return Vec::new();
    };

    let mut unknown = Vec::new();
    let table = document.as_table();

    for (key, item) in table.iter() {
        if !matches!(
            key,
            "accounts" | "providers" | "tabbar" | "display" | "pane" | "precondition"
        ) {
            push(&mut unknown, text, key, item_span(item));
        }
    }

    if let Some(providers) = table.get("providers").and_then(to_table) {
        for (id, value) in providers.iter() {
            if !known_providers.contains(&id) {
                push(
                    &mut unknown,
                    text,
                    &format!("providers.{id}"),
                    item_span(value),
                );
            }
        }
    }

    let Some(accounts) = table.get("accounts").and_then(Item::as_array_of_tables) else {
        return unknown;
    };

    for (index, account) in accounts.iter().enumerate() {
        for (key, item) in account.iter() {
            if !matches!(
                key,
                "id" | "provider" | "label" | "enabled" | "options" | "credential"
            ) {
                push(
                    &mut unknown,
                    text,
                    &format!("accounts[{index}].{key}"),
                    item_span(item),
                );
            }
        }

        let provider = account.get("provider").and_then(Item::as_str).unwrap_or("");
        let known = known_options(provider);
        if let Some(options) = account.get("options").and_then(to_table) {
            for (key, item) in options.iter() {
                if !known.contains(&key) {
                    push(
                        &mut unknown,
                        text,
                        &format!("accounts[{index}].options.{key}"),
                        item_span(item),
                    );
                }
            }
        }

        if let Some(credential) = account.get("credential").and_then(to_table) {
            for (key, item) in credential.iter() {
                if !matches!(key, "kind" | "name") {
                    push(
                        &mut unknown,
                        text,
                        &format!("accounts[{index}].credential.{key}"),
                        item_span(item),
                    );
                }
            }
        }
    }

    unknown
}

fn push(unknown: &mut Vec<UnknownField>, text: &str, field: &str, span: Span) {
    unknown.push(UnknownField {
        line: span.map_or(1, |span| line_of(text, span.0)),
        field: field.to_string(),
    });
}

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
            tabbar: parse_tabbar(text, path, &document, &[])?,
            display: parse_display(text, path, &document)?,
            pane: parse_pane(text, path, &document)?,
            precondition: parse_precondition(text, path, &document)?,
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
        tabbar: parse_tabbar(text, path, &document, &accounts)?,
        accounts,
        providers: parse_providers(text, path, &document)?,
        display: parse_display(text, path, &document)?,
        pane: parse_pane(text, path, &document)?,
        precondition: parse_precondition(text, path, &document)?,
    })
}

/// A validated account to append, in the flat terms a command has after it has
/// checked the provider, the credential shape and the option vocabulary.
///
/// It carries plain values rather than a `toml_edit::Table` so the caller does not
/// need the editor dependency, and so there is exactly one place where an account
/// becomes TOML.
#[derive(Debug, Clone)]
pub struct NewAccount<'a> {
    pub id: &'a str,
    pub provider: &'a str,
    pub label: &'a str,
    pub credential: CredentialRef,
    /// `options` keys and values, in the order the user gave them.
    pub options: &'a [(String, String)],
    pub enabled: bool,
}

/// Appends one account to config text, leaving every existing byte alone.
///
/// `toml_edit` rewrites only the syntax tree it was asked to change, so comments,
/// blank lines and the user's own key order outside the insertion survive a
/// roundtrip. The returned text still has to be parsed and validated by the caller:
/// this function guarantees structure, not that the provider exists or that an id is
/// unique.
pub fn append_account(
    text: &str,
    path: &Path,
    account: &NewAccount<'_>,
) -> Result<String, ConfigError> {
    let mut document: DocumentMut = text.parse().map_err(|error: toml_edit::TomlError| {
        let offset = error.span().map(|span| span.start).unwrap_or(0);
        ConfigError {
            path: path.to_path_buf(),
            line: line_of(text, offset),
            field: "<toml syntax>".to_string(),
            detail: error.message().to_string(),
        }
    })?;

    if document.get("accounts").is_none() {
        document.insert("accounts", Item::ArrayOfTables(ArrayOfTables::new()));
    }

    let span = document.get("accounts").and_then(item_span);
    let Some(tables) = document
        .get_mut("accounts")
        .and_then(Item::as_array_of_tables_mut)
    else {
        return Err(invalid(
            text,
            path,
            "accounts",
            span,
            "expected an array of tables (`[[accounts]]`)",
        ));
    };

    let mut table = account_table(account);
    if !text.trim().is_empty() {
        // Keep the insertion readable and make it provable in a test: every byte of
        // the old document is still a prefix, and the new block starts on a fresh line.
        table.decor_mut().set_prefix("\n");
    }
    tables.push(table);

    Ok(document.to_string())
}

/// Replaces `path` with `text` through a temporary sibling and a rename.
///
/// A reader sees either the previous document or the complete new one. The parent
/// directory is created when it does not exist; the secret store is never touched.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the config path has no valid file name",
        ));
    };

    crate::atomic::write(directory, name, text.as_bytes())
}

fn account_table(account: &NewAccount<'_>) -> Table {
    let mut table = Table::new();
    table.insert("id", value(account.id));
    table.insert("provider", value(account.provider));
    table.insert("label", value(account.label));

    let mut credential = InlineTable::new();
    credential.insert("kind", Value::from(kind_name(account.credential.kind)));
    if let Some(name) = account.credential.name.as_deref() {
        credential.insert("name", Value::from(name));
    }
    table.insert("credential", Item::Value(Value::InlineTable(credential)));

    if !account.options.is_empty() {
        let mut options = InlineTable::new();
        for (key, setting) in account.options {
            options.insert(key, Value::from(setting.as_str()));
        }
        table.insert("options", Item::Value(Value::InlineTable(options)));
    }

    if !account.enabled {
        table.insert("enabled", value(false));
    }

    table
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

/// Reads `[tabbar]`. Absent section, and absent keys inside it, keep the defaults.
///
/// An entry in `accounts` that names no declared account is rejected here rather
/// than skipped at print time: a typo in a status bar would otherwise be invisible.
fn parse_tabbar(
    text: &str,
    path: &Path,
    document: &Document<String>,
    accounts: &[Account],
) -> Result<TabbarConfig, ConfigError> {
    let mut tabbar = TabbarConfig::default();

    let Some(item) = document.as_table().get("tabbar") else {
        return Ok(tabbar);
    };
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            "tabbar",
            item_span(item),
            "expected a table (`[tabbar]`)",
        ));
    };

    for (key, setting) in table.iter() {
        let field = format!("tabbar.{key}");
        match key {
            "accounts" => tabbar.accounts = Some(account_list(text, path, &field, setting)?),
            "default_format" => tabbar.default_format = text_setting(text, path, &field, setting)?,
            "formats" => {
                tabbar.formats = formats(
                    text,
                    path,
                    &field,
                    item_span(setting).or(item_span(item)),
                    setting,
                    accounts,
                )?;
            }
            "format" => {
                return Err(invalid(
                    text,
                    path,
                    &field,
                    item_span(setting),
                    "`format` is the line most accounts get; write `default_format`, and `[tabbar.formats]` for one account",
                ));
            }
            "max_accounts" => tabbar.max_accounts = count(text, path, &field, setting)?,
            "budget_cells" => tabbar.budget_cells = count(text, path, &field, setting)?,
            "show_stale" => tabbar.show_stale = bool_setting(text, path, &field, setting)?,
            "trigger_refresh" => {
                tabbar.trigger_refresh = bool_setting(text, path, &field, setting)?;
            }
            other => {
                return Err(invalid(
                    text,
                    path,
                    &field,
                    item_span(setting),
                    format!(
                        "unknown setting \"{other}\"; expected accounts, default_format, formats, max_accounts, budget_cells, show_stale or trigger_refresh"
                    ),
                ));
            }
        }
    }

    if let Some(ids) = &tabbar.accounts {
        let line = table
            .get("accounts")
            .and_then(item_span)
            .map_or(1, |span| line_of(text, span.0));

        for (index, id) in ids.iter().enumerate() {
            if !accounts.iter().any(|account| account.id.as_str() == id) {
                let known: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
                let list = if known.is_empty() {
                    "none configured".to_string()
                } else {
                    known.join(", ")
                };
                return Err(ConfigError {
                    path: path.to_path_buf(),
                    line,
                    field: format!("tabbar.accounts[{index}]"),
                    detail: format!("unknown account \"{id}\"; configured accounts: {list}"),
                });
            }
        }
    }

    Ok(tabbar)
}

/// Reads `[display]`. An absent section, and absent keys inside it, keep balances in
/// the currency each provider stated.
///
/// Neither key is guessed at: a currency code is taken as written (uppercased, the
/// way ISO spells it), and a rate that is missing stays missing. The pane says so
/// instead of converting with a number nobody gave it.
fn parse_display(
    text: &str,
    path: &Path,
    document: &Document<String>,
) -> Result<DisplayConfig, ConfigError> {
    let mut display = DisplayConfig::default();

    let Some(item) = document.as_table().get("display") else {
        return Ok(display);
    };
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            "display",
            item_span(item),
            "expected a table (`[display]`)",
        ));
    };

    for (key, setting) in table.iter() {
        let field = format!("display.{key}");
        match key {
            "currency" => display.currency = Some(currency_code(text, path, &field, setting)?),
            "rate" => display.rate = rates(text, path, &field, setting)?,
            other => {
                return Err(invalid(
                    text,
                    path,
                    &field,
                    item_span(setting),
                    format!("unknown setting \"{other}\"; expected currency or rate"),
                ));
            }
        }
    }

    Ok(display)
}

/// Reads `[pane]`. An absent section keeps the defaults `setup` writes into the
/// Herdr plugin manifest.
///
/// A dimension is either a number of cells or a percentage string, matching what
/// Herdr accepts in a manifest; anything else is rejected here rather than written
/// into a manifest Herdr would refuse to load.
fn parse_pane(
    text: &str,
    path: &Path,
    document: &Document<String>,
) -> Result<PaneConfig, ConfigError> {
    let mut pane = PaneConfig::default();

    let Some(item) = document.as_table().get("pane") else {
        return Ok(pane);
    };
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            "pane",
            item_span(item),
            "expected a table (`[pane]`)",
        ));
    };

    for (key, setting) in table.iter() {
        let field = format!("pane.{key}");
        match key {
            "width" => pane.width = Some(pane_size(text, path, &field, setting)?),
            "height" => pane.height = Some(pane_size(text, path, &field, setting)?),
            "key" => pane.key = Some(pane_key(text, path, &field, setting)?),
            other => {
                return Err(invalid(
                    text,
                    path,
                    &field,
                    item_span(setting),
                    format!("unknown setting \"{other}\"; expected width, height or key"),
                ));
            }
        }
    }

    Ok(pane)
}

/// Reads `[precondition]`. No section means no precondition: today's behaviour.
///
/// Every condition is a table of its own, and a refresh must satisfy all of them, so a
/// future kind is a sibling section this parser grows a branch for. A section that
/// names no condition is rejected: `[precondition]` on its own reads as "guard the
/// refresh" and would hold nothing.
fn parse_precondition(
    text: &str,
    path: &Path,
    document: &Document<String>,
) -> Result<Option<PreconditionConfig>, ConfigError> {
    let Some(item) = document.as_table().get("precondition") else {
        return Ok(None);
    };
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            "precondition",
            item_span(item),
            "expected a table of conditions (`[precondition.public_ip]`)",
        ));
    };

    let mut precondition = PreconditionConfig::default();
    for (key, setting) in table.iter() {
        let field = format!("precondition.{key}");
        match key {
            "public_ip" => {
                precondition.public_ip =
                    Some(parse_public_ip_condition(text, path, &field, setting)?);
            }
            other => {
                return Err(invalid(
                    text,
                    path,
                    &field,
                    item_span(setting),
                    format!("unknown condition \"{other}\"; this build knows public_ip"),
                ));
            }
        }
    }

    if precondition.public_ip.is_none() {
        return Err(invalid(
            text,
            path,
            "precondition",
            item_span(item),
            "expected a condition table such as `[precondition.public_ip]`",
        ));
    }

    Ok(Some(precondition))
}

/// Reads `[precondition.public_ip]`: the addresses a refresh may run from, and
/// optionally the echo endpoint that answers with the current one.
fn parse_public_ip_condition(
    text: &str,
    path: &Path,
    field: &str,
    item: &Item,
) -> Result<PublicIpConfig, ConfigError> {
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected a table (`[precondition.public_ip]`)",
        ));
    };

    let mut expect = None;
    let mut endpoint = None;
    for (key, setting) in table.iter() {
        let name = format!("{field}.{key}");
        match key {
            "expect" => expect = Some(addresses(text, path, &name, setting)?),
            "endpoint" => {
                endpoint = Some(required_str(
                    text,
                    path,
                    &name,
                    Some(setting),
                    item_span(setting),
                )?);
            }
            other => {
                return Err(invalid(
                    text,
                    path,
                    &name,
                    item_span(setting),
                    format!(
                        "unknown setting \"{other}\"; this condition reads expect and endpoint"
                    ),
                ));
            }
        }
    }

    let Some(expect) = expect else {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "missing `expect`; expected an IP address or an array of them",
        ));
    };

    Ok(PublicIpConfig { expect, endpoint })
}

/// Reads `public_ip.expect`: one address, or an array any member of which passes.
///
/// Exact addresses only. A dual-stack machine may answer with either family, so
/// listing one address of each is the remedy rather than matching loosely.
fn addresses(
    text: &str,
    path: &Path,
    field: &str,
    item: &Item,
) -> Result<Vec<IpAddr>, ConfigError> {
    if let Some(value) = item.as_str() {
        return Ok(vec![ip(text, path, field, value, item_span(item))?]);
    }

    let Some(values) = item.as_array() else {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected an IP address or an array of them",
        ));
    };

    if values.is_empty() {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "must name at least one address",
        ));
    }

    let mut expect = Vec::with_capacity(values.len());
    for value in values.iter() {
        let span = value.span().map(|span| (span.start, span.end));
        let Some(address) = value.as_str() else {
            return Err(invalid(text, path, field, span, "expected an IP address"));
        };
        expect.push(ip(text, path, field, address, span)?);
    }

    Ok(expect)
}

fn ip(
    text: &str,
    path: &Path,
    field: &str,
    address: &str,
    span: Span,
) -> Result<IpAddr, ConfigError> {
    address.parse().map_err(|_| {
        invalid(
            text,
            path,
            field,
            span,
            format!("expected an IP address, such as 203.0.113.7; got \"{address}\""),
        )
    })
}

/// The modifiers Herdr understands before the key itself.
///
/// Kept as a small vocabulary rather than "anything before the last `+`": a misspelt
/// modifier would otherwise be written into Herdr's config and never fire.
const MODIFIERS: &[&str] = &[
    "prefix", "ctrl", "control", "alt", "opt", "option", "shift", "super", "cmd", "command", "meta",
];

/// Named keys, besides a single character, that a binding may end with.
const KEY_NAMES: &[&str] = &[
    "tab",
    "space",
    "enter",
    "return",
    "esc",
    "escape",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "minus",
    "plus",
    "comma",
    "period",
    "slash",
    "backslash",
    "semicolon",
    "quote",
    "backtick",
];

/// Reads `pane.key`: modifiers joined by `+`, then one character or a named key.
///
/// Modifiers and key names are stored lowercase, which is how Herdr spells them; a
/// single-character key keeps the case the user wrote. A value that could never bind
/// — no modifier, an unknown one, a repeated one, an empty segment — is rejected here,
/// where the line can be named, rather than written into Herdr's config silently.
fn pane_key(text: &str, path: &Path, field: &str, item: &Item) -> Result<String, ConfigError> {
    let span = item_span(item);
    let expected = "expected a key such as \"prefix+u\" or \"ctrl+alt+x\"";

    let Some(value) = item.as_str().map(str::trim) else {
        return Err(invalid(text, path, field, span, expected));
    };
    let parts: Vec<&str> = value.split('+').collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return Err(invalid(text, path, field, span, expected));
    }

    let (key, modifiers) = parts.split_last().expect("at least two parts");
    let mut seen: Vec<String> = Vec::with_capacity(modifiers.len());
    for modifier in modifiers {
        let name = modifier.to_ascii_lowercase();
        if !MODIFIERS.contains(&name.as_str()) {
            return Err(invalid(
                text,
                path,
                field,
                span,
                format!(
                    "unknown modifier \"{modifier}\"; expected one of: {}",
                    MODIFIERS.join(", ")
                ),
            ));
        }
        if seen.contains(&name) {
            return Err(invalid(
                text,
                path,
                field,
                span,
                format!("modifier \"{modifier}\" appears twice"),
            ));
        }
        seen.push(name);
    }

    let mut characters = key.chars();
    let single = match (characters.next(), characters.next()) {
        (Some(character), None) => Some(character),
        _ => None,
    };
    let key = match single {
        Some(character) if !character.is_whitespace() => character.to_string(),
        Some(character) => {
            return Err(invalid(
                text,
                path,
                field,
                span,
                format!("a key must not be whitespace, got \"{character}\""),
            ));
        }
        None if KEY_NAMES.contains(&key.to_ascii_lowercase().as_str()) => key.to_ascii_lowercase(),
        None => {
            return Err(invalid(
                text,
                path,
                field,
                span,
                format!(
                    "expected a single character or a named key such as {}",
                    KEY_NAMES[..6].join(", ")
                ),
            ));
        }
    };

    Ok(format!("{}+{key}", seen.join("+")))
}

/// Reads one popup dimension: cells, or a percentage such as `"80%"`.
fn pane_size(text: &str, path: &Path, field: &str, item: &Item) -> Result<PaneSize, ConfigError> {
    let span = item_span(item);
    let expected = "expected a number of cells or a percentage such as \"80%\"";

    if let Some(cells) = item.as_integer() {
        return u16::try_from(cells)
            .ok()
            .filter(|cells| *cells > 0)
            .map(PaneSize::Cells)
            .ok_or_else(|| invalid(text, path, field, span, expected));
    }

    let Some(value) = item.as_str().map(str::trim) else {
        return Err(invalid(text, path, field, span, expected));
    };
    let Some(number) = value.strip_suffix('%') else {
        return Err(invalid(text, path, field, span, expected));
    };

    let parsed: f64 = number.trim().parse().map_err(|_| {
        invalid(
            text,
            path,
            field,
            span,
            "expected a percentage such as \"80%\"",
        )
    })?;
    if !parsed.is_finite() || parsed <= 0.0 || parsed > 100.0 {
        return Err(invalid(
            text,
            path,
            field,
            span,
            "a percentage must be greater than 0 and at most 100",
        ));
    }

    Ok(PaneSize::Percent(format!("{}%", number.trim())))
}

/// Reads `display.currency`: a non-empty code, uppercased so `cny` and `CNY` agree.
fn currency_code(text: &str, path: &Path, field: &str, item: &Item) -> Result<String, ConfigError> {
    let Some(code) = item.as_str().map(str::trim) else {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected a currency code such as \"CNY\"",
        ));
    };
    if code.is_empty() {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "must not be empty",
        ));
    }

    Ok(code.to_ascii_uppercase())
}

/// Reads `display.rate`: source currency to a positive number of target units.
fn rates(
    text: &str,
    path: &Path,
    field: &str,
    item: &Item,
) -> Result<BTreeMap<String, f64>, ConfigError> {
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected a table of rates (`rate = { USD = 7.1 }`)",
        ));
    };

    let mut rates = BTreeMap::new();
    for (code, value) in table.iter() {
        let name = format!("{field}.{code}");
        let rate = match (value.as_float(), value.as_integer()) {
            (Some(rate), _) => rate,
            (None, Some(rate)) => rate as f64,
            _ => {
                return Err(invalid(
                    text,
                    path,
                    &name,
                    item_span(value),
                    "expected a number of target units per unit of this currency",
                ));
            }
        };

        if !rate.is_finite() || rate <= 0.0 {
            return Err(invalid(
                text,
                path,
                &name,
                item_span(value),
                "a rate must be a positive number",
            ));
        }
        rates.insert(code.trim().to_ascii_uppercase(), rate);
    }

    Ok(rates)
}

/// Reads `tabbar.accounts`: the subset of account ids to show, in this order.
fn account_list(
    text: &str,
    path: &Path,
    field: &str,
    item: &Item,
) -> Result<Vec<String>, ConfigError> {
    let Some(values) = item.as_array() else {
        return Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected an array of account ids",
        ));
    };

    let mut ids = Vec::with_capacity(values.len());
    for value in values.iter() {
        let span = value.span().map(|span| (span.start, span.end));
        match value.as_str() {
            Some(id) if !id.trim().is_empty() => ids.push(id.to_string()),
            Some(_) => return Err(invalid(text, path, field, span, "must not be empty")),
            None => return Err(invalid(text, path, field, span, "expected a string")),
        }
    }

    Ok(ids)
}

/// Reads `[tabbar.formats]`: one template per account id.
///
/// An id no account declares is an error rather than a setting that never applies: a
/// typo here is silent otherwise, and the line would quietly keep the default.
fn formats(
    text: &str,
    path: &Path,
    field: &str,
    span: Span,
    item: &Item,
    accounts: &[Account],
) -> Result<BTreeMap<String, String>, ConfigError> {
    let Some(table) = to_table(item) else {
        return Err(invalid(
            text,
            path,
            field,
            span,
            "expected a table of account ids (`[tabbar.formats]`)",
        ));
    };

    let mut formats = BTreeMap::new();
    for (id, setting) in table.iter() {
        let entry = format!("{field}.{id}");

        if !accounts.iter().any(|account| account.id.as_str() == id) {
            let known: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
            return Err(invalid(
                text,
                path,
                &entry,
                item_span(setting).or(span),
                format!(
                    "no account has id \"{id}\"; the config declares {}",
                    if known.is_empty() {
                        "none".to_string()
                    } else {
                        known.join(", ")
                    }
                ),
            ));
        }

        formats.insert(id.to_string(), text_setting(text, path, &entry, setting)?);
    }

    Ok(formats)
}

fn text_setting(text: &str, path: &Path, field: &str, item: &Item) -> Result<String, ConfigError> {
    match item.as_str() {
        Some(value) => Ok(value.to_string()),
        None => Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected a string",
        )),
    }
}

fn bool_setting(text: &str, path: &Path, field: &str, item: &Item) -> Result<bool, ConfigError> {
    match item.as_bool() {
        Some(value) => Ok(value),
        None => Err(invalid(
            text,
            path,
            field,
            item_span(item),
            "expected a boolean",
        )),
    }
}

/// Reads a whole, non-negative count: accounts on the line, or columns to spend.
fn count(text: &str, path: &Path, field: &str, item: &Item) -> Result<usize, ConfigError> {
    let span = item_span(item);
    let Some(value) = item.as_integer() else {
        return Err(invalid(text, path, field, span, "expected a whole number"));
    };

    usize::try_from(value).map_err(|_| invalid(text, path, field, span, "must not be negative"))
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
        "keychain" => CredentialKind::Keychain,
        "managed" => CredentialKind::Managed,
        "none" => CredentialKind::None,
        other => {
            let kind_span = credential.get("kind").and_then(item_span).or(span);
            return Err(invalid(
                text,
                path,
                &field("kind"),
                kind_span,
                format!(
                    "unknown credential kind \"{other}\"; expected one of: env, secret, file, keychain, managed, none"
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

    if kind == CredentialKind::Keychain {
        let valid = name.rsplit_once('/').is_some_and(|(service, account)| {
            !service.trim().is_empty() && !account.trim().is_empty()
        });
        if !valid {
            let name_span = credential.get("name").and_then(item_span).or(span);
            return Err(invalid(
                text,
                path,
                &field("name"),
                name_span,
                "a keychain entry is named `service/account`, with both parts non-empty",
            ));
        }
    }

    if kind == CredentialKind::Managed {
        let invalid_name = name.trim().is_empty()
            || name == "."
            || name == ".."
            || name.starts_with('.')
            || name.contains('/')
            || name.contains('\\');
        if invalid_name {
            let name_span = credential.get("name").and_then(item_span).or(span);
            return Err(invalid(
                text,
                path,
                &field("name"),
                name_span,
                "a managed credential name is one file-name component, not a path",
            ));
        }
    }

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
    use std::collections::BTreeMap;
    use std::net::IpAddr;
    use std::path::Path;

    use super::{load, parse, unknown_fields};
    use crate::config::{ProviderConfig, TabbarConfig};
    use crate::domain::CredentialKind;
    use crate::precondition::PublicIpConfig;

    const PATH: &str = "/tmp/quorgi-test/config.toml";
    const PROVIDERS: &[&str] = &["codex"];

    fn config_path() -> &'static Path {
        Path::new(PATH)
    }

    fn address(text: &str) -> IpAddr {
        text.parse().expect("an IP address")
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
    fn every_credential_kind_parses() {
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

[[accounts]]
id = "e"
provider = "codex"
credential = { kind = "keychain", name = "qianwen-cli/cli_credentials" }

[[accounts]]
id = "f"
provider = "codex"
credential = { kind = "managed", name = "qianwen-personal" }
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
                CredentialKind::Keychain,
                CredentialKind::Managed,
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
    fn a_keychain_name_must_be_service_slash_account() {
        let text = r#"
[[accounts]]
id = "a"
provider = "codex"
credential = { kind = "keychain", name = "qianwen-cli" }
"#;

        let error = parse(text, config_path(), PROVIDERS).expect_err("no account part");
        let message = error.to_string();

        assert!(message.contains("service/account"), "{message}");
    }

    #[test]
    fn a_managed_name_must_be_one_file_name_component() {
        for name in ["../qianwen", "a/b", ".hidden"] {
            let text = format!(
                "[[accounts]]\nid = \"a\"\nprovider = \"codex\"\ncredential = {{ kind = \"managed\", name = \"{name}\" }}\n"
            );

            let error = parse(&text, config_path(), PROVIDERS).expect_err("a path is not a name");
            let message = error.to_string();

            assert!(message.contains("one file-name component"), "{message}");
        }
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

    #[test]
    fn tabbar_defaults_apply_when_the_section_is_absent() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.tabbar, TabbarConfig::default());
        assert_eq!(config.tabbar.accounts, None);
        assert_eq!(config.tabbar.default_format, "{short} {lefts[0]}");
        assert!(config.tabbar.formats.is_empty());
        assert_eq!(config.tabbar.max_accounts, 2);
        assert_eq!(config.tabbar.budget_cells, 32);
        assert!(config.tabbar.show_stale);
        assert!(
            config.tabbar.trigger_refresh,
            "a stale line refreshes itself unless told not to"
        );
    }

    #[test]
    fn every_tabbar_setting_is_read() {
        let text = r#"
[tabbar]
accounts = ["codex-home", "codex-work"]
default_format = "{account} {useds[0]}"
max_accounts = 3
budget_cells = 48
show_stale = false
trigger_refresh = false

[[accounts]]
id = "codex-work"
provider = "codex"

[[accounts]]
id = "codex-home"
provider = "codex"
"#;

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(
            config.tabbar,
            TabbarConfig {
                accounts: Some(vec!["codex-home".to_string(), "codex-work".to_string()]),
                default_format: "{account} {useds[0]}".to_string(),
                formats: BTreeMap::new(),
                max_accounts: 3,
                budget_cells: 48,
                show_stale: false,
                trigger_refresh: false,
            }
        );
    }

    #[test]
    fn an_account_can_name_the_template_it_prints() {
        let text = r#"
[tabbar]
default_format = "{short} {meter}"

[tabbar.formats]
glm-work = "{short} {bars}"
relay = "{short} {balance}"

[[accounts]]
id = "glm-work"
provider = "codex"

[[accounts]]
id = "relay"
provider = "codex"
"#;

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.tabbar.default_format, "{short} {meter}");
        assert_eq!(
            config.tabbar.formats.get("glm-work").map(String::as_str),
            Some("{short} {bars}")
        );
        assert_eq!(
            config.tabbar.formats.get("relay").map(String::as_str),
            Some("{short} {balance}")
        );
    }

    #[test]
    fn a_template_for_an_account_no_config_declares_is_rejected() {
        let text = r#"
[tabbar.formats]
glm-wrok = "{short}"

[[accounts]]
id = "glm-work"
provider = "codex"
"#;

        let error = parse(text, config_path(), PROVIDERS).expect_err("a typo in an id");

        assert_eq!(error.field, "tabbar.formats.glm-wrok");
        assert!(
            error.detail.contains("glm-work"),
            "the message names the accounts the config does declare: {}",
            error.detail
        );
    }

    #[test]
    fn the_retired_format_key_names_its_replacement() {
        let text = "[tabbar]\nformat = \"{short}\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("a key this build renamed");

        assert_eq!(error.field, "tabbar.format");
        assert!(error.detail.contains("default_format"), "{}", error.detail);
    }

    #[test]
    fn an_unknown_tabbar_setting_names_the_field_the_value_and_the_line() {
        let text = "[tabbar]\nbudget_cells = 32\nalignment = \"left\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown setting");

        assert_eq!(error.field, "tabbar.alignment");
        assert_eq!(error.line, 3);
        assert!(error.detail.contains("alignment"), "{}", error.detail);
        assert!(error.detail.contains("budget_cells"), "{}", error.detail);
        assert!(
            error.detail.contains("trigger_refresh"),
            "the message lists the settings this build knows: {}",
            error.detail
        );
    }

    #[test]
    fn a_wrongly_typed_tabbar_setting_is_rejected() {
        for (text, field) in [
            ("[tabbar]\ndefault_format = 7\n", "tabbar.default_format"),
            ("[tabbar]\nshow_stale = \"yes\"\n", "tabbar.show_stale"),
            (
                "[tabbar]\ntrigger_refresh = \"no\"\n",
                "tabbar.trigger_refresh",
            ),
            ("[tabbar]\nmax_accounts = 2.5\n", "tabbar.max_accounts"),
            ("[tabbar]\nbudget_cells = \"32\"\n", "tabbar.budget_cells"),
            ("[tabbar]\naccounts = \"codex-work\"\n", "tabbar.accounts"),
        ] {
            let error = parse(text, config_path(), PROVIDERS).expect_err("wrong type");

            assert_eq!(error.field, field, "{text}");
            assert_eq!(error.line, 2, "{text}");
        }
    }

    #[test]
    fn a_negative_tabbar_count_is_rejected() {
        let text = "[tabbar]\nbudget_cells = -1\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("negative count");

        assert_eq!(error.field, "tabbar.budget_cells");
        assert!(error.detail.contains("negative"), "{}", error.detail);
    }

    #[test]
    fn a_tabbar_account_list_must_name_declared_accounts() {
        let text = "[tabbar]\naccounts = [\"codex-work\", \"ghost\"]\n\n[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown account");

        assert_eq!(error.field, "tabbar.accounts[1]");
        assert!(error.detail.contains("ghost"), "{}", error.detail);
        assert!(error.detail.contains("codex-work"), "{}", error.detail);
    }

    #[test]
    fn a_tabbar_section_that_is_not_a_table_is_rejected() {
        let text = "tabbar = 3\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("not a table");

        assert_eq!(error.field, "tabbar");
        assert_eq!(error.line, 1);
    }

    #[test]
    fn pane_defaults_apply_when_the_section_is_absent() {
        let config = parse("", config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.pane, super::PaneConfig::default());
        assert_eq!(config.pane.width, None);
        assert_eq!(config.pane.height, None);
        assert_eq!(config.pane.key, None);
    }

    #[test]
    fn pane_sizes_accept_cells_and_percentages() {
        let text = "[pane]\nwidth = 120\nheight = \"55%\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.pane.width, Some(super::PaneSize::Cells(120)));
        assert_eq!(
            config.pane.height,
            Some(super::PaneSize::Percent("55%".to_string()))
        );
    }

    #[test]
    fn a_pane_key_is_read_and_normalised() {
        for (text, expected) in [
            ("[pane]\nkey = \"prefix+u\"\n", "prefix+u"),
            ("[pane]\nkey = \"ctrl+alt+x\"\n", "ctrl+alt+x"),
            ("[pane]\nkey = \"Prefix+Tab\"\n", "prefix+tab"),
            ("[pane]\nkey = \"prefix+1\"\n", "prefix+1"),
            ("[pane]\nkey = \"prefix+minus\"\n", "prefix+minus"),
        ] {
            let config = parse(text, config_path(), PROVIDERS).expect("valid config");

            assert_eq!(config.pane.key.as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn a_key_herdr_could_never_bind_is_rejected_at_its_line() {
        for (text, detail) in [
            ("[pane]\nkey = \"g\"\n", "expected a key"),
            ("[pane]\nkey = \"prefix+\"\n", "expected a key"),
            ("[pane]\nkey = \"+u\"\n", "expected a key"),
            ("[pane]\nkey = \"hyper+u\"\n", "unknown modifier"),
            ("[pane]\nkey = \"ctrl+ctrl+x\"\n", "appears twice"),
            ("[pane]\nkey = \"prefix+unknown\"\n", "named key"),
            ("[pane]\nkey = \"prefix+ \"\n", "expected a key"),
            ("[pane]\nkey = 7\n", "expected a key"),
            ("[pane]\nkey = \"\"\n", "expected a key"),
        ] {
            let error = parse(text, config_path(), PROVIDERS).expect_err("bad key");

            assert_eq!(error.field, "pane.key", "{text}");
            assert_eq!(error.line, 2, "{text}");
            assert!(error.detail.contains(detail), "{text}: {}", error.detail);
        }
    }

    #[test]
    fn a_pane_size_that_herdr_would_reject_is_rejected_here() {
        for (text, field) in [
            ("[pane]\nwidth = 0\n", "pane.width"),
            ("[pane]\nwidth = -10\n", "pane.width"),
            ("[pane]\nwidth = 70000\n", "pane.width"),
            ("[pane]\nheight = \"tall\"\n", "pane.height"),
            ("[pane]\nheight = \"0%\"\n", "pane.height"),
            ("[pane]\nheight = \"120%\"\n", "pane.height"),
            ("[pane]\nheight = true\n", "pane.height"),
            ("[pane]\ndepth = 2\n", "pane.depth"),
        ] {
            let error = parse(text, config_path(), PROVIDERS).expect_err("bad pane size");

            assert_eq!(error.field, field, "{text}");
            assert_eq!(error.line, 2, "{text}");
        }
    }

    #[test]
    fn a_pane_section_is_not_an_unknown_field() {
        let text = "[pane]\nwidth = 100\n";

        assert!(super::unknown_fields(text, PROVIDERS, options_of).is_empty());
    }

    fn options_of(provider: &str) -> &'static [&'static str] {
        match provider {
            "codex" => &["base_url"],
            _ => &[],
        }
    }

    #[test]
    fn unknown_fields_are_named_with_their_line() {
        let text = concat!(
            "[history]\n",
            "enabled = true\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "enabeld = false\n",
            "options = { base_url = \"https://relay.example.com\", region = \"eu\" }\n",
            "credential = { kind = \"env\", name = \"CODEX\", scope = \"user\" }\n",
        );

        let unknown = super::unknown_fields(text, PROVIDERS, options_of);
        let fields: Vec<(&str, usize)> = unknown
            .iter()
            .map(|field| (field.field.as_str(), field.line))
            .collect();

        assert_eq!(
            fields,
            [
                ("history", 1),
                ("accounts[0].enabeld", 7),
                ("accounts[0].options.region", 8),
                ("accounts[0].credential.scope", 9),
            ]
        );
    }

    #[test]
    fn an_unknown_provider_section_is_reported_but_a_known_one_is_not() {
        let text = "[providers.codex]\nttl_secs = 60\n\n[providers.codexx]\nttl_secs = 60\n";

        let unknown = super::unknown_fields(text, PROVIDERS, options_of);

        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].field, "providers.codexx");
    }

    #[test]
    fn a_known_config_has_no_unknown_fields() {
        let text = concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "options = { base_url = \"https://relay.example.com\" }\n",
            "credential = { kind = \"env\", name = \"CODEX\" }\n",
        );

        assert!(super::unknown_fields(text, PROVIDERS, options_of).is_empty());
    }

    #[test]
    fn text_that_does_not_parse_has_nothing_to_enumerate() {
        assert!(super::unknown_fields("[[accounts]", PROVIDERS, options_of).is_empty());
    }

    fn new_account(id: &str) -> (String, String, Vec<(String, String)>) {
        (
            id.to_string(),
            "codex".to_string(),
            vec![(
                "base_url".to_string(),
                "https://relay.example.com".to_string(),
            )],
        )
    }

    #[test]
    fn appending_an_account_keeps_every_existing_byte() {
        let text = concat!(
            "# written by hand\n",
            "\n",
            "[tabbar]\n",
            "trigger_refresh = false\n",
            "\n",
            "[[accounts]]\n",
            "provider = \"codex\" # provider first, deliberately\n",
            "id = \"codex-work\"\n",
        );
        let (id, provider, options) = new_account("codex-new");

        let updated = super::append_account(
            text,
            config_path(),
            &super::NewAccount {
                id: &id,
                provider: &provider,
                label: "Codex New",
                credential: crate::domain::CredentialRef {
                    kind: CredentialKind::File,
                    name: Some("/tmp/auth.json".to_string()),
                },
                options: &options,
                enabled: true,
            },
        )
        .expect("appended");

        assert!(
            updated.starts_with(text),
            "the original document must survive byte for byte:\n{updated}"
        );

        let config = parse(&updated, config_path(), PROVIDERS).expect("valid config");
        let ids: Vec<&str> = config
            .accounts
            .iter()
            .map(|account| account.id.as_str())
            .collect();
        assert_eq!(ids, ["codex-work", "codex-new"]);
        assert_eq!(config.accounts[0].provider.as_str(), "codex");
        assert_eq!(config.accounts[1].label, "Codex New");
        assert_eq!(
            config.accounts[1].credential.name.as_deref(),
            Some("/tmp/auth.json")
        );
        assert_eq!(
            config.accounts[1].option_text("base_url").as_deref(),
            Some("https://relay.example.com")
        );
    }

    #[test]
    fn appending_to_an_empty_file_creates_the_first_account() {
        let (id, provider, options) = new_account("codex-new");

        let updated = super::append_account(
            "",
            config_path(),
            &super::NewAccount {
                id: &id,
                provider: &provider,
                label: &id,
                credential: crate::domain::CredentialRef {
                    kind: CredentialKind::None,
                    name: None,
                },
                options: &options,
                enabled: true,
            },
        )
        .expect("appended");

        assert!(updated.starts_with("[[accounts]]\n"), "{updated}");
        let config = parse(&updated, config_path(), PROVIDERS).expect("valid config");
        assert_eq!(config.accounts.len(), 1);
        assert_eq!(config.accounts[0].credential.kind, CredentialKind::None);
    }

    #[test]
    fn appending_after_other_sections_leaves_their_order_alone() {
        let text = "[tabbar]\ndefault_format = \"{short}\"\n";
        let (id, provider, options) = new_account("codex-new");

        let updated = super::append_account(
            text,
            config_path(),
            &super::NewAccount {
                id: &id,
                provider: &provider,
                label: &id,
                credential: crate::domain::CredentialRef {
                    kind: CredentialKind::None,
                    name: None,
                },
                options: &options,
                enabled: true,
            },
        )
        .expect("appended");

        assert!(updated.starts_with(text), "{updated}");
        let config = parse(&updated, config_path(), PROVIDERS).expect("valid config");
        assert_eq!(config.tabbar.default_format, "{short}");
        assert_eq!(config.accounts.len(), 1);
    }

    #[test]
    fn a_missing_display_section_keeps_balances_in_their_own_currency() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.display, super::DisplayConfig::default());
        assert_eq!(config.display.currency, None);
        assert!(config.display.rate.is_empty());
        assert_eq!(config.display.conversion("USD"), None);
    }

    #[test]
    fn display_reads_one_target_currency_and_the_rates_that_reach_it() {
        let text = "[display]\ncurrency = \"cny\"\nrate = { USD = 7.1, EUR = 8 }\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.display.currency.as_deref(), Some("CNY"));
        assert_eq!(config.display.conversion("USD"), Some(("CNY", 7.1)));
        assert_eq!(config.display.conversion("EUR"), Some(("CNY", 8.0)));
        assert_eq!(
            config.display.conversion("CNY"),
            None,
            "already the target currency; converting would be a no-op with a rate nobody supplied"
        );
        assert_eq!(config.display.conversion("JPY"), None, "no rate, no guess");
    }

    #[test]
    fn a_currency_without_a_rate_still_parses_and_names_what_is_missing() {
        let text = "[display]\ncurrency = \"CNY\"\nrate = { EUR = 8.0 }\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.display.conversion("USD"), None);
        assert_eq!(config.display.conversion("EUR"), Some(("CNY", 8.0)));
    }

    #[test]
    fn a_rate_must_be_a_positive_number() {
        for body in ["rate = { USD = 0 }", "rate = { USD = -1.5 }"] {
            let text = format!("[display]\ncurrency = \"CNY\"\n{body}\n");
            let error = parse(&text, config_path(), PROVIDERS).expect_err("invalid rate");
            assert_eq!(error.field, "display.rate.USD");
            assert!(error.detail.contains("positive"), "{}", error.detail);
        }

        let text = "[display]\ncurrency = \"CNY\"\nrate = { USD = \"7.1\" }\n";
        let error = parse(text, config_path(), PROVIDERS).expect_err("not a number");
        assert_eq!(error.field, "display.rate.USD");
    }

    #[test]
    fn an_empty_display_currency_is_rejected() {
        let text = "[display]\ncurrency = \"  \"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("empty currency");

        assert_eq!(error.field, "display.currency");
        assert_eq!(error.line, 2);
    }

    #[test]
    fn an_unknown_display_setting_is_named_with_its_line() {
        let text = "[display]\ncurrency = \"CNY\"\nrates = { USD = 7.1 }\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown setting");

        assert_eq!(error.field, "display.rates");
        assert_eq!(error.line, 3);
        assert!(
            error.detail.contains("currency or rate"),
            "{}",
            error.detail
        );
    }

    #[test]
    fn a_config_without_a_precondition_section_runs_every_refresh() {
        let text = "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");

        assert_eq!(config.precondition, None);
    }

    #[test]
    fn every_public_ip_condition_setting_is_read() {
        let text = "[precondition.public_ip]\nexpect = \"203.0.113.7\"\nendpoint = \"http://192.168.1.10:8080/ip\"\n";

        let config = parse(text, config_path(), PROVIDERS).expect("valid config");
        let condition = config
            .precondition
            .expect("the section is configured")
            .public_ip
            .expect("public_ip is configured");

        assert_eq!(condition.expect, [address("203.0.113.7")]);
        assert_eq!(
            condition.endpoint.as_deref(),
            Some("http://192.168.1.10:8080/ip")
        );
    }

    #[test]
    fn expect_accepts_one_address_or_a_list_of_them() {
        let single = "[precondition.public_ip]\nexpect = \"203.0.113.7\"\n";
        let listed = "[precondition.public_ip]\nexpect = [\"203.0.113.7\", \"2001:db8::1\"]\n";

        let single = parse(single, config_path(), PROVIDERS).expect("one address");
        let listed = parse(listed, config_path(), PROVIDERS).expect("a list");

        assert_eq!(
            single.precondition.expect("configured").public_ip,
            Some(PublicIpConfig {
                expect: vec![address("203.0.113.7")],
                endpoint: None,
            })
        );
        assert_eq!(
            listed.precondition.expect("configured").public_ip,
            Some(PublicIpConfig {
                expect: vec![address("203.0.113.7"), address("2001:db8::1")],
                endpoint: None,
            })
        );
    }

    #[test]
    fn an_unknown_precondition_condition_names_the_field_and_the_line() {
        let text = "[precondition.time_window]\nfrom = \"09:00\"\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown condition");

        assert_eq!(error.field, "precondition.time_window");
        assert_eq!(error.line, 1);
        assert!(error.detail.contains("public_ip"), "{}", error.detail);
    }

    #[test]
    fn an_unknown_public_ip_setting_names_the_field_and_the_line() {
        let text = "[precondition.public_ip]\nexpect = \"203.0.113.7\"\ntimeout = 3\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("unknown setting");

        assert_eq!(error.field, "precondition.public_ip.timeout");
        assert_eq!(error.line, 3);
        assert!(
            error.detail.contains("expect") && error.detail.contains("endpoint"),
            "the message lists the settings this build knows: {}",
            error.detail
        );
    }

    #[test]
    fn a_malformed_address_is_rejected_at_its_own_line() {
        let single = "[precondition.public_ip]\nexpect = \"203.0.113.700\"\n";
        let error = parse(single, config_path(), PROVIDERS).expect_err("not an address");
        assert_eq!(error.field, "precondition.public_ip.expect");
        assert_eq!(error.line, 2);
        assert!(
            error.detail.contains("203.0.113.700"),
            "the message names the value that failed to parse: {}",
            error.detail
        );

        let listed =
            "[precondition.public_ip]\nexpect = [\n  \"203.0.113.7\",\n  \"not an address\",\n]\n";
        let error = parse(listed, config_path(), PROVIDERS).expect_err("one bad member");
        assert_eq!(error.field, "precondition.public_ip.expect");
        assert_eq!(error.line, 4);
    }

    #[test]
    fn a_public_ip_condition_needs_an_address_to_compare_with() {
        let missing = "[precondition.public_ip]\nendpoint = \"http://192.168.1.10/ip\"\n";
        let error = parse(missing, config_path(), PROVIDERS).expect_err("no expect");
        assert_eq!(error.field, "precondition.public_ip");
        assert!(error.detail.contains("expect"), "{}", error.detail);

        let empty = "[precondition.public_ip]\nexpect = []\n";
        let error = parse(empty, config_path(), PROVIDERS).expect_err("an empty list");
        assert_eq!(error.field, "precondition.public_ip.expect");
        assert_eq!(error.line, 2);
    }

    #[test]
    fn a_precondition_section_that_guards_nothing_is_rejected() {
        let text = "[precondition]\n";

        let error = parse(text, config_path(), PROVIDERS).expect_err("no condition");

        assert_eq!(error.field, "precondition");
        assert!(
            error.detail.contains("public_ip"),
            "the message names the condition this build knows: {}",
            error.detail
        );
    }

    #[test]
    fn a_precondition_section_is_not_an_unknown_field() {
        let text = "[precondition.public_ip]\nexpect = \"203.0.113.7\"\n";

        let unknown = unknown_fields(text, PROVIDERS, |_| &[]);

        assert!(unknown.is_empty(), "{unknown:?}");
    }
}
