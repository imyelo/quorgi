//! Targeted edits to configuration text for graphical settings.
//!
//! Callers validate account fields, hold the shared config lock, compare the
//! revision, and write the returned text atomically. Existing TOML decorations
//! and fields outside the requested edit remain in their original tables.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, Value, value};

use crate::config::{self, Config, NewAccount};
use crate::domain::{CredentialKind, CredentialRef};

/// Editable display names without the config parser's effective ID fallback.
/// Missing and legacy empty names both appear as empty inputs in settings.
pub fn account_display_names(text: &str) -> BTreeMap<String, String> {
    let Ok(document) = text.parse::<DocumentMut>() else {
        return BTreeMap::new();
    };
    document
        .get("accounts")
        .and_then(Item::as_array_of_tables)
        .into_iter()
        .flatten()
        .filter_map(|account| {
            let id = account.get("id")?.as_str()?;
            let label = account.get("label").and_then(Item::as_str).unwrap_or("");
            Some((id.to_string(), label.to_string()))
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct Request {
    pub revision: String,
    #[serde(flatten)]
    pub operation: Operation,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    AddAccount {
        account: AccountInput,
    },
    EditAccount {
        account: AccountInput,
    },
    SetMonitoring {
        id: String,
        enabled: bool,
    },
    RemoveAccount {
        id: String,
    },
    ReorderAccounts {
        ids: Vec<String>,
    },
    SetDisplay {
        display: DisplayInput,
    },
    SetRefresh {
        provider: String,
        min_interval_secs: Option<u64>,
        ttl_secs: Option<u64>,
    },
    SetProtection {
        protection: ProtectionInput,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountInput {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub enabled: bool,
    pub credential: CredentialInput,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialInput {
    pub kind: String,
    pub name: Option<String>,
}

impl CredentialInput {
    pub fn reference(&self) -> Result<CredentialRef, String> {
        let kind = match self.kind.as_str() {
            "env" => CredentialKind::Env,
            "secret" => CredentialKind::Secret,
            "file" => CredentialKind::File,
            "keychain" => CredentialKind::Keychain,
            "managed" => CredentialKind::Managed,
            "none" => CredentialKind::None,
            _ => return Err("credential.kind is not supported".to_string()),
        };
        Ok(CredentialRef {
            kind,
            name: self.name.clone(),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayInput {
    pub currency: Option<String>,
    #[serde(default)]
    pub rate: BTreeMap<String, f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionInput {
    pub enabled: bool,
    #[serde(default)]
    pub expect: Vec<String>,
    pub endpoint: Option<String>,
}

/// A revision distinguishes an absent configuration from an existing empty file.
pub fn revision(text: Option<&str>) -> String {
    let mut hash = Sha256::new();
    hash.update(if text.is_some() {
        b"present\0".as_slice()
    } else {
        b"missing\0".as_slice()
    });
    hash.update(text.unwrap_or_default().as_bytes());
    format!("sha256:{:x}", hash.finalize())
}

/// Applies one operation and validates the complete resulting configuration.
pub fn update(
    text: &str,
    path: &Path,
    operation: &Operation,
    known_providers: &[&str],
    known_options: impl Fn(&str) -> &'static [&'static str],
) -> Result<String, String> {
    let config = config::parse(text, path, known_providers).map_err(|error| error.to_string())?;
    let mut document: DocumentMut = text
        .parse()
        .map_err(|_| "cannot parse configuration".to_string())?;
    match operation {
        Operation::AddAccount { account } => {
            if config
                .accounts
                .iter()
                .any(|old| old.id.as_str() == account.id)
            {
                return Err("account.id is already in use".to_string());
            }
            let options: Vec<_> = account
                .options
                .iter()
                .filter(|(_, setting)| !setting.trim().is_empty())
                .map(|(key, setting)| (key.clone(), setting.clone()))
                .collect();
            let mut updated = config::append_account(
                text,
                path,
                &NewAccount {
                    id: &account.id,
                    provider: &account.provider,
                    label: &account.label,
                    credential: account.credential.reference()?,
                    options: &options,
                    enabled: account.enabled,
                },
            )
            .map_err(|error| error.to_string())?;
            if account.label.trim().is_empty() {
                let mut added = updated
                    .parse::<DocumentMut>()
                    .map_err(|error| error.to_string())?;
                account_tables(&mut added)?
                    .iter_mut()
                    .last()
                    .expect("added account")
                    .remove("label");
                updated = added.to_string();
            }
            config::parse(&updated, path, known_providers).map_err(|error| error.to_string())?;
            return Ok(updated);
        }
        Operation::EditAccount { account } => {
            let index = account_index(&config, &account.id)?;
            if config.accounts[index].provider.as_str() != account.provider {
                return Err("an existing account's provider cannot be changed".to_string());
            }
            let table = account_tables(&mut document)?
                .get_mut(index)
                .expect("validated index");
            if account.label.trim().is_empty() {
                table.remove("label");
            } else {
                put(table, "label", Value::from(account.label.as_str()));
            }
            if table.contains_key("enabled") || !account.enabled {
                put(table, "enabled", Value::from(account.enabled));
            }
            let credential = nested(table, "credential")?;
            put(
                credential,
                "kind",
                Value::from(account.credential.kind.as_str()),
            );
            match account.credential.name.as_deref() {
                Some(name) => put(credential, "name", Value::from(name)),
                None => {
                    credential.remove("name");
                }
            }
            if table.contains_key("options") || !account.options.is_empty() {
                let options = nested(table, "options")?;
                for key in known_options(&account.provider) {
                    match account
                        .options
                        .get(*key)
                        .filter(|setting| !setting.trim().is_empty())
                    {
                        Some(setting) => {
                            let unchanged_integer = options
                                .get(key)
                                .and_then(Item::as_integer)
                                .is_some_and(|old| old.to_string() == *setting);
                            if !unchanged_integer {
                                put(options, key, Value::from(setting.as_str()));
                            }
                        }
                        None => {
                            options.remove(key);
                        }
                    }
                }
            }
        }
        Operation::SetMonitoring { id, enabled } => {
            let index = account_index(&config, id)?;
            let table = account_tables(&mut document)?
                .get_mut(index)
                .expect("validated index");
            if table.contains_key("enabled") || !enabled {
                put(table, "enabled", Value::from(*enabled));
            }
        }
        Operation::RemoveAccount { id } => {
            let index = account_index(&config, id)?;
            account_tables(&mut document)?.remove(index);
            if account_tables(&mut document)?.is_empty() {
                document.remove("accounts");
            }
            remove_tabbar_reference(&mut document, id);
        }
        Operation::ReorderAccounts { ids } => {
            let expected: BTreeSet<_> = config
                .accounts
                .iter()
                .map(|account| account.id.as_str())
                .collect();
            let actual: BTreeSet<_> = ids.iter().map(String::as_str).collect();
            if ids.len() != config.accounts.len() || actual.len() != ids.len() || actual != expected
            {
                return Err("ids must contain every configured account exactly once".to_string());
            }
            if !ids.is_empty() {
                let old = account_tables(&mut document)?.clone();
                let mut positions = Vec::new();
                for table in old.iter() {
                    account_positions(table, &mut positions);
                }
                positions.sort_unstable();
                let mut positions = positions.into_iter();
                let mut reordered = ArrayOfTables::new();
                for id in ids {
                    let index = account_index(&config, id)?;
                    let mut table = old.get(index).expect("validated index").clone();
                    set_account_positions(&mut table, &mut positions);
                    reordered.push(table);
                }
                document.insert("accounts", Item::ArrayOfTables(reordered));
            }
        }
        Operation::SetDisplay { display } => {
            let table = nested(document.as_table_mut(), "display")?;
            match display.currency.as_deref() {
                Some(currency) => put(table, "currency", Value::from(currency)),
                None => {
                    table.remove("currency");
                }
            }
            if display.rate.is_empty() {
                table.remove("rate");
            } else {
                let rates = nested(table, "rate")?;
                let old: Vec<_> = rates.iter().map(|(key, _)| key.to_string()).collect();
                for key in old {
                    if !display.rate.contains_key(&key) {
                        rates.remove(&key);
                    }
                }
                for (key, rate) in &display.rate {
                    put(rates, key, Value::from(*rate));
                }
            }
            if table.is_empty() {
                document.remove("display");
            }
        }
        Operation::SetRefresh {
            provider,
            min_interval_secs,
            ttl_secs,
        } => {
            if !known_providers.contains(&provider.as_str()) {
                return Err("refresh provider is not supported".to_string());
            }
            let providers = nested(document.as_table_mut(), "providers")?;
            let table = nested(providers, provider)?;
            for (key, setting) in [
                ("min_interval_secs", min_interval_secs),
                ("ttl_secs", ttl_secs),
            ] {
                match setting {
                    Some(seconds) => put(
                        table,
                        key,
                        Value::from(
                            i64::try_from(*seconds)
                                .map_err(|_| "refresh interval is too large".to_string())?,
                        ),
                    ),
                    None => {
                        table.remove(key);
                    }
                }
            }
            if table.is_empty() {
                providers.remove(provider);
            }
            if providers.is_empty() {
                document.remove("providers");
            }
        }
        Operation::SetProtection { protection } => {
            if protection.enabled {
                let precondition = nested(document.as_table_mut(), "precondition")?;
                let table = nested(precondition, "public_ip")?;
                let mut addresses = Array::new();
                for address in &protection.expect {
                    addresses.push(address.as_str());
                }
                put(table, "expect", Value::Array(addresses));
                match protection
                    .endpoint
                    .as_deref()
                    .filter(|endpoint| !endpoint.trim().is_empty())
                {
                    Some(endpoint) => put(table, "endpoint", Value::from(endpoint)),
                    None => {
                        table.remove("endpoint");
                    }
                }
            } else if let Some(precondition) = document
                .get_mut("precondition")
                .and_then(Item::as_table_like_mut)
            {
                precondition.remove("public_ip");
                if precondition.is_empty() {
                    document.remove("precondition");
                }
            }
        }
    }
    let updated = document.to_string();
    config::parse(&updated, path, known_providers).map_err(|error| error.to_string())?;
    Ok(updated)
}

fn account_index(config: &Config, id: &str) -> Result<usize, String> {
    let indexes: Vec<_> = config
        .accounts
        .iter()
        .enumerate()
        .filter(|(_, account)| account.id.as_str() == id)
        .map(|(index, _)| index)
        .collect();
    match indexes.as_slice() {
        [index] => Ok(*index),
        [] => Err("the account no longer exists".to_string()),
        _ => Err("the account ID is ambiguous in the configuration".to_string()),
    }
}

fn account_tables(document: &mut DocumentMut) -> Result<&mut ArrayOfTables, String> {
    document
        .get_mut("accounts")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| "no accounts are configured".to_string())
}

fn nested<'a>(parent: &'a mut dyn TableLike, key: &str) -> Result<&'a mut dyn TableLike, String> {
    if !parent.contains_key(key) {
        parent.insert(key, Item::Table(Table::new()));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("{key} must be a table"))
}

fn put(table: &mut dyn TableLike, key: &str, mut new: Value) {
    if let Some(old) = table.get_mut(key).and_then(Item::as_value_mut) {
        if same_value(old, &new) {
            return;
        }
        *new.decor_mut() = old.decor().clone();
        *old = new;
    } else {
        table.insert(key, value(new));
    }
}

fn same_value(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::String(old), Value::String(new)) => old.value() == new.value(),
        (Value::Boolean(old), Value::Boolean(new)) => old.value() == new.value(),
        (Value::Integer(old), Value::Integer(new)) => old.value() == new.value(),
        (Value::Float(old), Value::Float(new)) => old.value() == new.value(),
        (Value::Integer(old), Value::Float(new)) => *old.value() as f64 == *new.value(),
        (Value::Array(old), Value::Array(new)) => {
            old.len() == new.len()
                && old
                    .iter()
                    .zip(new.iter())
                    .all(|(old, new)| same_value(old, new))
        }
        _ => false,
    }
}

fn account_positions(table: &Table, positions: &mut Vec<isize>) {
    if let Some(position) = table.position() {
        positions.push(position);
    }
    for (_, item) in table.iter() {
        match item {
            Item::Table(nested) => account_positions(nested, positions),
            Item::ArrayOfTables(tables) => {
                for nested in tables.iter() {
                    account_positions(nested, positions);
                }
            }
            _ => {}
        }
    }
}

fn set_account_positions(table: &mut Table, positions: &mut impl Iterator<Item = isize>) {
    if table.position().is_some() {
        table.set_position(Some(positions.next().expect("same account table count")));
    }
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(nested) => set_account_positions(nested, positions),
            Item::ArrayOfTables(tables) => {
                for nested in tables.iter_mut() {
                    set_account_positions(nested, positions);
                }
            }
            _ => {}
        }
    }
}

fn remove_tabbar_reference(document: &mut DocumentMut, id: &str) {
    let Some(tabbar) = document.get_mut("tabbar").and_then(Item::as_table_like_mut) else {
        return;
    };
    if let Some(accounts) = tabbar.get_mut("accounts").and_then(Item::as_array_mut) {
        let indexes: Vec<_> = accounts
            .iter()
            .enumerate()
            .filter(|(_, value)| value.as_str() == Some(id))
            .map(|(index, _)| index)
            .collect();
        for index in indexes.into_iter().rev() {
            accounts.remove(index);
        }
    }
    if let Some(formats) = tabbar.get_mut("formats").and_then(Item::as_table_like_mut) {
        formats.remove(id);
    }
}
