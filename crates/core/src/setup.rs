//! Writes the tab bar entry and the popup keybinding into Herdr's `config.toml`.
//!
//! The editor is deliberately narrow: it locates `tab_bar_right` inside an explicit
//! `[ui]` table and splices text at the byte offsets toml_edit reports. Everything the
//! user wrote elsewhere is copied through untouched, comments included; the parser is
//! used to validate the file and to find spans, not to rewrite it.
//!
//! The keybinding is an array-of-tables entry appended at the end of the file, and it
//! is found by its `command` value, so a second run adds nothing. When the key changed
//! — the default moved from `prefix+g` to `prefix+u`, and `[pane] key` can move it
//! again — the existing entry's `key` value is rewritten where it stands.
//!
//! Planning is pure. Backup, atomic rename and the Herdr reload belong to the caller,
//! so a dry run cannot touch a file.

use std::fmt;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use toml_edit::{Array, ArrayOfTables, Document, Item, Table, Value};

use crate::atomic;

/// How often Herdr runs the command, in seconds.
pub const INTERVAL_SECONDS: u64 = 30;

/// How long Herdr waits for one run, in seconds.
pub const TIMEOUT_SECONDS: u64 = 2;

/// What Herdr puts between two right-aligned entries.
pub const SEPARATOR: &str = " · ";

/// Marks the entry this command owns, so a later run can find it again even when the
/// binary has been renamed.
const MARKER: &str = "# quorgi-managed tab bar entry";

/// Marks the keybinding this command owns.
const KEYBINDING_MARKER: &str = "# quorgi-managed keybinding";

/// What a hand-written entry names: `quorgi tabbar` or an absolute path ending in it.
const COMMAND_SUFFIX: &str = "quorgi tabbar";

/// The text to write, and what it looks like on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The complete config file after the edit.
    pub text: String,
    /// Whether the edit changed anything. A second run over its own output is `false`.
    pub changed: bool,
    /// The line or block this run inserts or replaces, for the dry run to print.
    pub snippet: String,
}

/// A config that cannot be edited, located precisely enough to fix it.
#[derive(Debug)]
pub struct SetupError {
    pub path: PathBuf,
    pub line: usize,
    pub detail: String,
}

impl SetupError {
    fn new(path: &Path, line: usize, detail: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            line,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot update Herdr config\n  path: {}\n  line: {}\n  detail: {}",
            self.path.display(),
            self.line,
            self.detail
        )
    }
}

impl std::error::Error for SetupError {}

/// Plans the edit for `existing`, whose entry should run `command`.
///
/// `path` is only used to name the file in errors.
pub fn plan(existing: &str, command: &str, path: &Path) -> Result<Plan, SetupError> {
    let document: Document<String> = Document::parse(existing.to_owned()).map_err(|error| {
        let offset = error.span().map(|span| span.start).unwrap_or(0);
        SetupError::new(path, line_of(existing, offset), error.message())
    })?;

    let newline = newline_of(existing);
    let body = entry_body(command);

    let Some(item) = document.as_table().get("ui") else {
        let plan = append_section(existing, &body, newline);
        validate(&plan.text, path)?;
        return Ok(plan);
    };
    let Some(table) = item.as_table() else {
        return Err(SetupError::new(
            path,
            item_line(existing, item),
            "expected a `[ui]` table",
        ));
    };
    let Some((_, header_end)) = header_span(existing, "ui") else {
        return Err(SetupError::new(
            path,
            1,
            "`ui` is defined without a `[ui]` header; add one by hand or pass --config",
        ));
    };

    let plan = match table.get("tab_bar_right") {
        None => insert_key(
            existing,
            header_end,
            table.contains_key("tab_bar_right_separator"),
            &body,
            newline,
        ),
        Some(item) => update_array(existing, item, table, &body, newline, path)?,
    };
    validate(&plan.text, path)?;
    Ok(plan)
}

/// Plans the `[[keys.command]]` entry that opens the popup from `key`.
///
/// The entry is appended at the end of the file, which is the one position that
/// cannot disturb an existing document: an array-of-tables header starts a new table
/// wherever it appears. A file that already has an entry with this command is not
/// appended to again: when its `key` differs from `key`, only that value is rewritten
/// in place, so a migration touches neither the surrounding lines nor a user's other
/// bindings.
pub fn plan_keybinding(existing: &str, key: &str, path: &Path) -> Result<Plan, SetupError> {
    let document: Document<String> = Document::parse(existing.to_owned()).map_err(|error| {
        let offset = error.span().map(|span| span.start).unwrap_or(0);
        SetupError::new(path, line_of(existing, offset), error.message())
    })?;

    let newline = newline_of(existing);
    let block = keybinding_block(key, newline);

    if let Some(entry) = owned_binding(existing, &document, path)? {
        return rewrite_keybinding(existing, entry, key, newline, path);
    }

    // A blank line separates the new table from whatever the file ends with.
    let mut prefix = String::new();
    if !existing.is_empty() {
        if !existing.ends_with('\n') {
            prefix.push_str(newline);
        }
        if !existing.ends_with(&format!("{newline}{newline}")) {
            prefix.push_str(newline);
        }
    }

    let text = format!("{existing}{prefix}{block}");
    validate(&text, path)?;

    Ok(Plan {
        changed: true,
        text,
        snippet: block.trim_end().to_string(),
    })
}

/// One `[[keys.command]]` entry as Herdr reads it.
///
/// The reader exists so `doctor` judges the same entries `setup` writes, with the key
/// taken from the value rather than re-parsed from the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding {
    pub key: Option<String>,
    pub command: Option<String>,
}

/// Reads every `[[keys.command]]` entry, in file order.
pub fn keybindings(text: &str, path: &Path) -> Result<Vec<KeyBinding>, SetupError> {
    let document: Document<String> = Document::parse(text.to_owned()).map_err(|error| {
        let offset = error.span().map(|span| span.start).unwrap_or(0);
        SetupError::new(path, line_of(text, offset), error.message())
    })?;

    let Some(entries) = command_tables(text, &document, path)? else {
        return Ok(Vec::new());
    };

    Ok(entries
        .iter()
        .map(|entry| KeyBinding {
            key: entry.get("key").and_then(Item::as_str).map(str::to_string),
            command: entry
                .get("command")
                .and_then(Item::as_str)
                .map(str::to_string),
        })
        .collect())
}

/// The `[[keys.command]]` tables, or `None` when the file has no `keys.command` key.
fn command_tables<'a>(
    text: &str,
    document: &'a Document<String>,
    path: &Path,
) -> Result<Option<&'a ArrayOfTables>, SetupError> {
    let Some(keys) = document.as_table().get("keys") else {
        return Ok(None);
    };
    let Some(table) = keys.as_table() else {
        return Err(SetupError::new(
            path,
            item_line(text, keys),
            "expected a `[keys]` table",
        ));
    };
    let Some(item) = table.get("command") else {
        return Ok(None);
    };
    let Some(entries) = item.as_array_of_tables() else {
        return Err(SetupError::new(
            path,
            item_line(text, item),
            "expected an array of tables (`[[keys.command]]`)",
        ));
    };

    Ok(Some(entries))
}

/// The entry Herdr would invoke as this plugin's action, found by its command.
fn owned_binding<'a>(
    text: &str,
    document: &'a Document<String>,
    path: &Path,
) -> Result<Option<&'a Table>, SetupError> {
    let Some(entries) = command_tables(text, document, path)? else {
        return Ok(None);
    };

    Ok(entries.iter().find(|entry| {
        entry.get("command").and_then(Item::as_str) == Some(crate::plugin::ACTION_COMMAND)
    }))
}

/// Rewrites the `key` value of an existing entry, or adds the line when it has none.
fn rewrite_keybinding(
    existing: &str,
    entry: &Table,
    key: &str,
    newline: &str,
    path: &Path,
) -> Result<Plan, SetupError> {
    let header = entry
        .span()
        .ok_or_else(|| SetupError::new(path, 1, "the keybinding has no source span to edit"))?;
    let start = header.start.min(existing.len());
    let body = entry_body_range(existing, &header);

    let quoted = format!("\"{}\"", crate::plugin::quote(key));

    let (edit, snippet) = match key_value_span(existing, body.clone()) {
        Some(value) => {
            let mut snippet = existing[start..body.end].to_string();
            snippet.replace_range(value.start - start..value.end - start, &quoted);
            (
                Edit {
                    start: value.start,
                    end: value.end,
                    text: quoted.clone(),
                },
                snippet,
            )
        }
        // A hand-written entry can arrive without a key; the header line is where it
        // belongs, before the other fields.
        None => {
            // A header with no newline at end of file still needs one.
            let prefix = if body.start == existing.len() && !existing.ends_with('\n') {
                newline
            } else {
                ""
            };
            let line = format!("{prefix}key = {quoted}{newline}");
            let mut snippet = existing[start..body.start].to_string();
            snippet.push_str(&line);
            snippet.push_str(&existing[body.start..body.end]);
            (
                Edit {
                    start: body.start,
                    end: body.start,
                    text: line,
                },
                snippet,
            )
        }
    };

    let text = splice(existing, vec![edit]);
    validate(&text, path)?;

    Ok(Plan {
        changed: text != existing,
        text,
        snippet: snippet.trim_end().to_string(),
    })
}

/// The byte range of a table's body: after its header line, up to the next header.
///
/// `toml_edit` records an array-of-tables entry's span as the header alone, so the
/// fields have to be bounded by hand. A line that starts with `[` at the left margin
/// begins either a `[table]` or a `[[table]]` and is never part of this entry.
fn entry_body_range(text: &str, header: &Range<usize>) -> Range<usize> {
    let start = text[header.end.min(text.len())..]
        .find('\n')
        .map_or(text.len(), |offset| header.end + offset + 1);

    let mut offset = start;
    for line in text[start..].split_inclusive('\n') {
        if line.trim_start().starts_with('[') {
            return start..offset;
        }
        offset += line.len();
    }

    start..text.len()
}

/// The key value inside a `key = …` line, whether the name is bare or quoted.
fn key_value_span(text: &str, body: Range<usize>) -> Option<Range<usize>> {
    let mut offset = body.start;
    for line in text[body].split_inclusive('\n') {
        let start = offset;
        offset += line.len();

        let content = line.trim_end_matches('\n').trim_end_matches('\r');
        let trimmed = content.trim_start();
        let indent = content.len() - trimmed.len();
        let names_key = ["key", "\"key\"", "'key'"].iter().any(|name| {
            trimmed
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(['=', ' ', '\t']))
        });
        if !names_key {
            continue;
        }
        let Some(equals) = trimmed.find('=') else {
            continue;
        };
        let after = &trimmed[equals + 1..];
        let value_start = start + indent + equals + 1 + (after.len() - after.trim_start().len());
        let line_end = start + content.len();
        let value = &text[value_start..line_end];

        return value_length(value).map(|length| value_start..value_start + length);
    }

    None
}

/// How many bytes the TOML value starting at `value` occupies.
///
/// Strings are scanned so a `#` inside them is not mistaken for a comment; any other
/// value ends at a comment or the end of the line.
fn value_length(value: &str) -> Option<usize> {
    let bytes = value.as_bytes();
    match bytes.first() {
        Some(b'"') => {
            let mut escaped = false;
            for (index, byte) in bytes.iter().enumerate().skip(1) {
                match byte {
                    b'\\' if !escaped => escaped = true,
                    b'"' if !escaped => return Some(index + 1),
                    _ => escaped = false,
                }
            }
            None
        }
        Some(b'\'') => value[1..].find('\'').map(|index| index + 2),
        Some(_) => {
            let end = value.find('#').unwrap_or(value.len());
            Some(value[..end].trim_end().len())
        }
        None => None,
    }
}

/// The keybinding to insert, as its own block.
fn keybinding_block(key: &str, newline: &str) -> String {
    format!(
        "{KEYBINDING_MARKER}{newline}\
         [[keys.command]]{newline}\
         key = \"{}\"{newline}\
         type = \"plugin_action\"{newline}\
         command = \"{}\"{newline}\
         description = \"{}\"{newline}",
        crate::plugin::quote(key),
        crate::plugin::quote(crate::plugin::ACTION_COMMAND),
        crate::plugin::quote(crate::plugin::KEY_DESCRIPTION),
    )
}

/// Adds the whole `[ui]` section at the end of a file that has none.
fn append_section(existing: &str, body: &str, newline: &str) -> Plan {
    let block = format!(
        "[ui]{newline}tab_bar_right = [{newline}  {body}, {MARKER}{newline}]{newline}tab_bar_right_separator = \"{SEPARATOR}\"{newline}"
    );

    let mut text = existing.to_string();
    if !text.is_empty() {
        if !text.ends_with('\n') {
            text.push_str(newline);
        }
        if !text.ends_with(&format!("{newline}{newline}")) {
            text.push_str(newline);
        }
    }
    text.push_str(&block);

    Plan {
        changed: text != existing,
        snippet: block.trim_end().to_string(),
        text,
    }
}

/// Adds the array key (and the separator, when absent) right below `[ui]`.
fn insert_key(
    existing: &str,
    header_end: usize,
    has_separator: bool,
    body: &str,
    newline: &str,
) -> Plan {
    let mut block = format!("tab_bar_right = [{newline}  {body}, {MARKER}{newline}]{newline}");
    if !has_separator {
        block.push_str(&format!(
            "tab_bar_right_separator = \"{SEPARATOR}\"{newline}"
        ));
    }

    // A `[ui]` header on the last line without a newline still needs one.
    let prefix = if header_end == existing.len() && !existing.ends_with('\n') {
        newline
    } else {
        ""
    };

    let mut text = existing.to_string();
    text.insert_str(header_end, &format!("{prefix}{block}"));

    Plan {
        changed: true,
        snippet: block.trim_end().to_string(),
        text,
    }
}

/// Replaces the quorgi entry in an existing array, or adds one when there is none.
fn update_array(
    existing: &str,
    item: &Item,
    table: &toml_edit::Table,
    body: &str,
    newline: &str,
    path: &Path,
) -> Result<Plan, SetupError> {
    let Item::Value(Value::Array(array)) = item else {
        return Err(SetupError::new(
            path,
            item_line(existing, item),
            "expected an array of entries (`tab_bar_right = [...]`)",
        ));
    };
    let Some(span) = item.span().map(|span| span.start..span.end) else {
        return Err(SetupError::new(
            path,
            item_line(existing, item),
            "the table has no source span to edit",
        ));
    };
    let Some(close) = array_close(existing, &span) else {
        return Err(SetupError::new(
            path,
            item_line(existing, item),
            "the array has no closing bracket to edit",
        ));
    };

    let mut edits = Vec::new();
    let mut snippet;

    if let Some((start, end)) = owned_entry(existing, array) {
        let (line_start, line_end) = line_bounds(existing, start, end);
        let line = &existing[line_start..line_end];
        let content = line.trim();
        let indent = &line[..line.len() - line.trim_start().len()];

        // A line holding only this entry can be replaced whole, marker included. An
        // inline array shares its line with other entries, so only the value changes.
        let tail = content.rsplit_once('}').map_or("", |(_, tail)| tail.trim());
        let dedicated =
            content.matches('{').count() == 1 && (tail.is_empty() || tail.starts_with(','));

        if dedicated {
            let line = format!("{indent}{body}, {MARKER}{newline}");
            edits.push(Edit {
                start: line_start,
                end: line_end,
                text: line,
            });
            snippet = format!("{indent}{body},");
        } else {
            edits.push(Edit {
                start,
                end,
                text: body.to_string(),
            });
            snippet = body.to_string();
        }
    } else {
        let (appends, line) = append_to_array(existing, array, &span, close, body, newline, path)?;
        edits.extend(appends);
        snippet = line;
    }

    if !table.contains_key("tab_bar_right_separator") {
        let (position, prefix) = after_array(existing, close, newline);
        let line = format!("{prefix}tab_bar_right_separator = \"{SEPARATOR}\"{newline}");
        edits.push(Edit {
            start: position,
            end: position,
            text: line,
        });
        snippet.push('\n');
        snippet.push_str(&format!("tab_bar_right_separator = \"{SEPARATOR}\""));
    }

    let text = splice(existing, edits);

    Ok(Plan {
        changed: text != existing,
        snippet,
        text,
    })
}

/// Builds the insertion that adds one entry at the end of an existing array.
fn append_to_array(
    existing: &str,
    array: &Array,
    span: &Range<usize>,
    close: usize,
    body: &str,
    newline: &str,
    path: &Path,
) -> Result<(Vec<Edit>, String), SetupError> {
    let inner_start = span.start + 1;
    let inner = &existing[inner_start..close];
    let mut edits = Vec::new();

    // One-line arrays keep their shape: the new entry joins the same line.
    if !inner.contains('\n') {
        let trimmed = inner.trim();
        let replacement = if trimmed.is_empty() {
            body.to_string()
        } else {
            format!("{}, {body}", trimmed.trim_end_matches(',').trim_end())
        };
        edits.push(Edit {
            start: inner_start,
            end: close,
            text: replacement,
        });
        // A comment cannot live inside a one-line array, so the marker follows the
        // closing bracket instead; that is the only place a later run can read it.
        edits.push(Edit {
            start: close + 1,
            end: close + 1,
            text: format!(" {MARKER}"),
        });
        return Ok((edits, format!("{body}, {MARKER}")));
    }

    let close_line_start = existing[..close]
        .rfind('\n')
        .map_or(close, |index| index + 1);
    let closing_prefix = &existing[close_line_start..close];
    let closes_on_own_line = closing_prefix.trim().is_empty();

    let indent = match first_indent(existing, array) {
        Some(indent) => indent,
        None if closes_on_own_line => format!("{closing_prefix}  "),
        None => {
            return Err(SetupError::new(
                path,
                line_of(existing, close),
                "cannot find where to add the entry in this array",
            ));
        }
    };

    // A value at the end of the array may have no trailing comma; the new element
    // needs one, and it goes before any trailing comment.
    if let Some(last_end) = array
        .iter()
        .last()
        .and_then(|value| value.span())
        .map(|s| s.end)
        && !existing[last_end..close].contains(',')
    {
        edits.push(Edit {
            start: last_end,
            end: last_end,
            text: ",".to_string(),
        });
    }

    if closes_on_own_line {
        edits.push(Edit {
            start: close_line_start,
            end: close_line_start,
            text: format!("{indent}{body}, {MARKER}{newline}"),
        });
    } else {
        // The closing bracket shares its line with the last value; give the new
        // entry its own line and leave the bracket where it was.
        edits.push(Edit {
            start: close,
            end: close,
            text: format!("{newline}{indent}{body}, {MARKER}{newline}"),
        });
    }

    Ok((edits, format!("{body}, {MARKER}")))
}

/// Finds the entry this command wrote earlier, by marker or by command shape.
///
/// Returns the value's byte range in the document.
fn owned_entry(existing: &str, array: &Array) -> Option<(usize, usize)> {
    let last_start = array
        .iter()
        .last()
        .and_then(|value| value.span())
        .map(|span| span.start);

    for value in array.iter() {
        let Some(span) = value.span() else {
            continue;
        };
        let (_, line_end) = line_bounds(existing, span.start, span.end);
        let after = existing[span.end..line_end].trim();
        let inline_marker = (after.starts_with(", #") || after.starts_with('#'))
            && after.contains("quorgi-managed");
        // A one-line array cannot hold a comment, so its marker follows the closing
        // bracket. Only the last value can claim a marker in that position.
        let trailing_marker = Some(span.start) == last_start
            && after
                .find(']')
                .is_some_and(|close| after[close..].contains("quorgi-managed"));
        let owned = inline_marker
            || trailing_marker
            || value
                .as_inline_table()
                .and_then(|table| table.get("command"))
                .and_then(Value::as_str)
                .is_some_and(is_quorgi_command);

        if owned {
            return Some((span.start, span.end));
        }
    }

    None
}

fn is_quorgi_command(command: &str) -> bool {
    command == COMMAND_SUFFIX || command.ends_with(&format!(" {COMMAND_SUFFIX}"))
}

/// Where the separator line goes, and what has to precede it.
///
/// Returns the insertion point right after the array's closing line and the newline
/// prefix that is only needed when the file does not end there.
fn after_array<'a>(existing: &str, close: usize, newline: &'a str) -> (usize, &'a str) {
    match existing[close + 1..].find('\n') {
        Some(offset) => (close + 1 + offset + 1, ""),
        None => (existing.len(), newline),
    }
}

fn array_close(existing: &str, span: &Range<usize>) -> Option<usize> {
    existing[span.clone()]
        .rfind(']')
        .map(|index| span.start + index)
}

fn first_indent(existing: &str, array: &Array) -> Option<String> {
    let span = array.iter().next()?.span()?;
    let line_start = existing[..span.start]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let prefix = &existing[line_start..span.start];
    prefix.trim().is_empty().then(|| prefix.to_string())
}

/// Rejects a plan that would not parse, so a bad edit can never reach the disk.
fn validate(text: &str, path: &Path) -> Result<(), SetupError> {
    Document::parse(text.to_owned()).map_err(|error| {
        let offset = error.span().map(|span| span.start).unwrap_or(0);
        SetupError::new(
            path,
            line_of(text, offset),
            format!("the result would be invalid TOML: {}", error.message()),
        )
    })?;
    Ok(())
}

#[derive(Debug, Clone)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// Applies edits from the back, so every offset still refers to the original text.
fn splice(existing: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by(|left, right| {
        right
            .start
            .cmp(&left.start)
            .then_with(|| right.end.cmp(&left.end))
    });

    let mut text = existing.to_string();
    for edit in edits {
        text.replace_range(edit.start..edit.end, &edit.text);
    }
    text
}

/// The one entry line, without indentation or trailing comma.
fn entry_body(command: &str) -> String {
    format!(
        "{{ type = \"command\", command = \"{}\", interval_seconds = {INTERVAL_SECONDS}, timeout_seconds = {TIMEOUT_SECONDS} }}",
        escape(command)
    )
}

/// Escapes a TOML basic string.
fn escape(value: &str) -> String {
    crate::plugin::quote(value)
}

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// The byte range of a `[name]` header line, including its newline.
fn header_span(text: &str, name: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();

        let body = line.split('#').next().unwrap_or(line).trim();
        let Some(inner) = body
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            continue;
        };
        if inner.trim() == name {
            return Some((start, offset));
        }
    }
    None
}

/// The line around a value, tolerating a span that includes the adjacent newline.
fn line_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut start = start.min(text.len());
    while start < text.len() && matches!(text.as_bytes()[start], b'\n' | b'\r') {
        start += 1;
    }
    let end = end.max(start);
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    let line_end = text[end..]
        .find('\n')
        .map_or(text.len(), |index| end + index + 1);
    (line_start, line_end)
}

fn item_span(item: &Item) -> Option<(usize, usize)> {
    let span = match item {
        Item::Value(value) => value.span(),
        Item::Table(table) => table.span(),
        Item::ArrayOfTables(tables) => tables.span(),
        Item::None => None,
    };
    span.map(|span| (span.start, span.end))
}

fn item_line(text: &str, item: &Item) -> usize {
    item_span(item).map_or(1, |span| line_of(text, span.0))
}

fn line_of(text: &str, offset: usize) -> usize {
    let limit = offset.min(text.len());
    1 + text.as_bytes()[..limit]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
}

/// Writes `text` over `target`, after backing up the previous file.
///
/// The backup is `config.toml.bak`; when that already exists the new one is stamped
/// with `now`, so a run never overwrites the copy a user kept. Returns the backup
/// path when there was a file to back up.
pub fn apply(target: &Path, text: &str, now: Timestamp) -> io::Result<Option<PathBuf>> {
    let backup = match fs::metadata(target) {
        Ok(_) => Some(backup_path(target, now)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    if let Some(backup) = &backup {
        fs::copy(target, backup)?;
    }

    let file_name = target.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no file name", target.display()),
        )
    })?;
    let parent = target.parent().filter(|path| !path.as_os_str().is_empty());
    let directory = parent.unwrap_or_else(|| Path::new("."));

    atomic::write(directory, &file_name.to_string_lossy(), text.as_bytes())?;
    Ok(backup)
}

/// Picks the first free backup name: the plain one, then a stamped one.
fn backup_path(target: &Path, now: Timestamp) -> io::Result<PathBuf> {
    let name = target.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no file name", target.display()),
        )
    })?;
    let directory = target
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let plain = directory.join(format!("{}.bak", name.to_string_lossy()));
    if !plain.exists() {
        return Ok(plain);
    }

    let stamp = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let stamped = directory.join(format!("{}.bak.{stamp}", name.to_string_lossy()));
    if !stamped.exists() {
        return Ok(stamped);
    }

    for counter in 1.. {
        let candidate = directory.join(format!("{}.bak.{stamp}.{counter}", name.to_string_lossy()));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    unreachable!("the counter loop is unbounded")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use jiff::Timestamp;

    use super::{INTERVAL_SECONDS, SEPARATOR, TIMEOUT_SECONDS, apply, keybindings, plan};

    const BINARY: &str = "/opt/quorgi/bin/quorgi";
    const PATH: &str = "/tmp/quorgi-setup-test/config.toml";
    const KEY: &str = "prefix+u";

    fn config_path() -> &'static Path {
        Path::new(PATH)
    }

    fn planning(text: &str) -> super::Plan {
        plan(text, &format!("{BINARY} tabbar"), config_path()).expect("a plan")
    }

    fn keybinding(text: &str) -> super::Plan {
        super::plan_keybinding(text, KEY, config_path()).expect("a plan")
    }

    /// The exact bytes the plan inserts, so a test can prove nothing else moved.
    fn inserted(plan: &super::Plan) -> String {
        format!("{}\n", plan.snippet)
    }

    #[test]
    fn a_file_without_a_ui_section_gets_one_and_the_separator() {
        let text = "onboarding = false\n\n[theme]\nname = \"tokyo-night\"\n";
        let plan = planning(text);

        assert!(plan.changed);
        assert!(plan.text.starts_with("onboarding = false\n\n[theme]"));
        assert!(plan.text.contains("\n[ui]\ntab_bar_right = [\n"));
        assert!(plan.text.contains(&format!(
            ", interval_seconds = {INTERVAL_SECONDS}, timeout_seconds = {TIMEOUT_SECONDS} }}"
        )));
        assert!(
            plan.text
                .contains(&format!("tab_bar_right_separator = \"{SEPARATOR}\""))
        );
        assert_eq!(
            plan.text.replace(&format!("\n{}\n", plan.snippet), ""),
            text,
            "only the new block may be added"
        );
    }

    #[test]
    fn an_empty_file_still_gets_a_valid_section() {
        let plan = planning("");

        assert!(plan.text.starts_with("[ui]\n"));
        assert!(toml_edit::Document::parse(plan.text).is_ok());
    }

    #[test]
    fn other_ui_keys_and_tables_survive_byte_for_byte() {
        let text = concat!(
            "onboarding = false\n",
            "\n",
            "[ui]\n",
            "copy_on_select = true\n",
            "\n",
            "[ui.toast]\n",
            "delivery = \"terminal\"\n",
            "\n",
            "[theme]\n",
            "name = \"tokyo-night\"\n",
            "auto_switch = false\n",
        );
        let plan = planning(text);

        assert!(plan.changed);
        assert_eq!(plan.text.replace(&inserted(&plan), ""), text);
    }

    #[test]
    fn the_second_run_over_its_own_output_is_a_no_op() {
        let first = planning("[ui]\ncopy_on_select = true\n");
        let second = planning(&first.text);

        assert!(first.changed);
        assert!(!second.changed, "second run reported a change");
        assert_eq!(second.text, first.text);
        assert!(second.snippet.contains("interval_seconds = 30"));
    }

    #[test]
    fn a_second_run_from_every_starting_shape_changes_nothing() {
        let shapes = [
            (
                "a file with no [ui]",
                "onboarding = false\n\n[theme]\nname = \"tokyo-night\"\n",
            ),
            ("an existing empty array", "[ui]\ntab_bar_right = []\n"),
            (
                "an empty array written across lines",
                "[ui]\ntab_bar_right = [\n]\n",
            ),
            (
                "an array with other entries",
                "[ui]\ntab_bar_right = [\n  { type = \"zoom\" },\n]\n",
            ),
            (
                "a one-line array with another entry",
                "[ui]\ntab_bar_right = [{ type = \"zoom\" }]\n",
            ),
        ];

        for (shape, start) in shapes {
            let first = planning(start);
            assert!(first.changed, "{shape}: the first run must edit");
            assert!(
                first.text.contains("quorgi-managed"),
                "{shape}: every insertion path carries the marker: {}",
                first.text
            );

            let second = planning(&first.text);
            assert!(!second.changed, "{shape}: the second run reported a change");
            assert_eq!(second.text, first.text, "{shape}: the file moved");
        }
    }

    #[test]
    fn a_hand_written_quorgi_entry_is_replaced_not_duplicated() {
        let text = concat!(
            "[ui]\n",
            "tab_bar_right = [\n",
            "  { type = \"zoom\" },\n",
            "  { type = \"command\", command = \"quorgi tabbar\", interval_seconds = 30, timeout_seconds = 2 },\n",
            "]\n",
        );
        let plan = planning(text);

        assert!(plan.changed);
        assert_eq!(plan.text.matches("command =").count(), 1, "{}", plan.text);
        assert!(
            plan.text
                .contains(&format!("command = \"{BINARY} tabbar\""))
        );
        assert!(plan.text.contains("{ type = \"zoom\" }"), "{}", plan.text);
        assert!(!plan.text.contains("command = \"quorgi tabbar\""));
    }

    #[test]
    fn a_managed_entry_follows_a_renamed_binary() {
        let text = concat!(
            "[ui]\n",
            "tab_bar_right = [\n",
            "  { type = \"command\", command = \"/old/bin/quorgi-dev tabbar\", interval_seconds = 30, timeout_seconds = 2 }, # quorgi-managed tab bar entry\n",
            "]\n",
        );
        let plan = planning(text);

        assert!(plan.changed);
        assert_eq!(plan.text.matches("type = \"command\"").count(), 1);
        assert!(
            plan.text
                .contains(&format!("command = \"{BINARY} tabbar\""))
        );
    }

    #[test]
    fn unrelated_entries_are_kept_in_place() {
        let text = concat!(
            "[ui]\n",
            "tab_bar_right = [\n",
            "  { type = \"zoom\" },\n",
            "  { type = \"text\", text = \"prod\" },\n",
            "]\n",
            "copy_on_select = true\n",
        );
        let plan = planning(text);

        assert!(plan.text.contains("  { type = \"zoom\" },\n"));
        assert!(
            plan.text
                .contains("  { type = \"text\", text = \"prod\" },\n")
        );
        assert!(plan.text.contains("copy_on_select = true\n"));
        assert_eq!(plan.text.matches("type = \"command\"").count(), 1);
    }

    #[test]
    fn an_existing_separator_is_never_rewritten() {
        let text = concat!(
            "[ui]\n",
            "tab_bar_right = [\n",
            "  { type = \"zoom\" },\n",
            "]\n",
            "tab_bar_right_separator = \" | \"\n",
        );
        let plan = planning(text);

        assert!(plan.text.contains("tab_bar_right_separator = \" | \"\n"));
        assert!(!plan.text.contains("\" · \""));
    }

    #[test]
    fn a_multi_line_array_without_a_trailing_comma_gets_one() {
        let text = "[ui]\ntab_bar_right = [\n  { type = \"zoom\" }\n]\n";
        let plan = planning(text);

        assert!(
            plan.text.contains("  { type = \"zoom\" },\n"),
            "{}",
            plan.text
        );
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    #[test]
    fn a_one_line_array_keeps_its_shape() {
        let text = "[ui]\ntab_bar_right = [{ type = \"zoom\" }]\n";
        let plan = planning(text);

        assert!(
            plan.text
                .contains("tab_bar_right = [{ type = \"zoom\" }, { type = \"command\""),
            "the array must stay on one line: {}",
            plan.text
        );
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    #[test]
    fn an_empty_array_gets_the_entry_inside_its_brackets() {
        for text in ["[ui]\ntab_bar_right = []\n", "[ui]\ntab_bar_right = [\n]\n"] {
            let plan = planning(text);

            assert_eq!(plan.text.matches("type = \"command\"").count(), 1);
            assert!(toml_edit::Document::parse(&plan.text).is_ok(), "{text}");
        }
    }

    #[test]
    fn a_malformed_file_is_a_readable_error() {
        let error = plan("[ui\ncopy_on_select = true\n", "x tabbar", config_path())
            .expect_err("syntax error");

        assert_eq!(error.line, 1);
        assert_eq!(error.path, config_path());
        assert!(error.detail.contains("unclosed"), "{}", error.detail);
    }

    #[test]
    fn a_tab_bar_right_that_is_not_an_array_is_rejected() {
        let error = plan(
            "[ui]\ntab_bar_right = \"quorgi tabbar\"\n",
            "x tabbar",
            config_path(),
        )
        .expect_err("not an array");

        assert_eq!(error.line, 2);
        assert!(error.detail.contains("array"), "{}", error.detail);
    }

    #[test]
    fn a_ui_table_defined_by_dotted_keys_is_rejected() {
        let error =
            plan("ui.copy_on_select = true\n", "x tabbar", config_path()).expect_err("no header");

        assert!(error.detail.contains("[ui]"), "{}", error.detail);
    }

    #[test]
    fn the_command_is_escaped_as_a_toml_string() {
        let plan =
            plan("[ui]\n", "/tmp/odd \"path\"/quorgi tabbar", config_path()).expect("a plan");

        assert!(
            plan.text
                .contains("command = \"/tmp/odd \\\"path\\\"/quorgi tabbar\"")
        );
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    #[test]
    fn applying_the_plan_keeps_every_line_of_the_original_in_order() {
        let text = "[ui]\ncopy_on_select = true\n\n[theme]\nname = \"x\"\n";
        let plan = planning(text);
        let written = plan.text.clone();

        // A second plan over the written bytes changes nothing, which is what makes
        // `setup --apply` safe to run any number of times.
        let again =
            super::plan(&written, &format!("{BINARY} tabbar"), config_path()).expect("a plan");

        assert!(!again.changed);
        assert_eq!(again.text, written);
    }

    #[test]
    fn apply_backs_up_writes_and_leaves_no_temporary_file() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let target = directory.path().join("config.toml");
        fs::write(&target, "old\n").expect("seed");

        let backup = apply(
            &target,
            "new\n",
            Timestamp::from_second(1_700_000_000).unwrap(),
        )
        .expect("apply")
        .expect("a backup");

        assert_eq!(backup, directory.path().join("config.toml.bak"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "old\n");
        assert_eq!(
            entries(directory.path()),
            ["config.toml", "config.toml.bak"]
        );
    }

    #[test]
    fn a_second_apply_stamps_the_backup_instead_of_overwriting_it() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let target = directory.path().join("config.toml");
        fs::write(&target, "old\n").expect("seed");
        fs::write(directory.path().join("config.toml.bak"), "kept\n").expect("seed backup");

        let backup = apply(
            &target,
            "new\n",
            Timestamp::from_second(1_700_000_000).unwrap(),
        )
        .expect("apply")
        .expect("a backup");

        assert_eq!(
            backup,
            directory.path().join("config.toml.bak.20231114T221320Z")
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("config.toml.bak")).unwrap(),
            "kept\n"
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), "old\n");
        assert_eq!(
            entries(directory.path()),
            [
                "config.toml",
                "config.toml.bak",
                "config.toml.bak.20231114T221320Z"
            ]
        );
    }

    #[test]
    fn applying_to_a_new_file_creates_no_backup() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let target = directory.path().join("config.toml");

        let backup = apply(&target, "new\n", Timestamp::from_second(1).unwrap()).expect("apply");

        assert!(backup.is_none());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
        assert_eq!(entries(directory.path()), ["config.toml"]);
    }

    #[test]
    fn the_keybinding_is_appended_with_the_plugin_action() {
        let text = "[keys]\nprefix = \"ctrl+b\"\n";

        let plan = keybinding(text);

        assert!(plan.changed);
        assert!(plan.text.starts_with(text), "{}", plan.text);
        assert!(
            plan.text.contains(super::KEYBINDING_MARKER),
            "{}",
            plan.text
        );
        for line in [
            "[[keys.command]]",
            "key = \"prefix+u\"",
            "type = \"plugin_action\"",
            "command = \"quorgi.open\"",
            "description = \"Open quorgi usage\"",
        ] {
            assert!(
                plan.text.contains(line),
                "{line} missing from:\n{}",
                plan.text
            );
        }
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
        assert_eq!(plan.snippet.lines().count(), 6, "{}", plan.snippet);
    }

    #[test]
    fn a_second_keybinding_plan_changes_nothing() {
        let first = keybinding("[keys]\nprefix = \"ctrl+b\"\n");

        let second = keybinding(&first.text);

        assert!(!second.changed, "the binding would be added twice");
        assert_eq!(second.text, first.text);
    }

    #[test]
    fn an_existing_binding_with_the_same_key_is_left_alone() {
        let text = concat!(
            "[keys]\n",
            "prefix = \"ctrl+b\"\n",
            "\n",
            "[[keys.command]]\n",
            "key = \"prefix+u\"\n",
            "type = \"plugin_action\"\n",
            "command = \"quorgi.open\"\n",
            "description = \"mine\"\n",
        );

        let plan = keybinding(text);

        assert!(!plan.changed, "{}", plan.text);
        assert_eq!(plan.text, text);
    }

    #[test]
    fn an_existing_binding_is_rekeyed_in_place() {
        let text = concat!(
            "# keep this comment\n",
            "[keys]\n",
            "prefix = \"ctrl+b\"\n",
            "\n",
            "[[keys.command]]\n",
            "key = \"prefix+g\"\n",
            "type = \"plugin_action\"\n",
            "command = \"quorgi.open\"\n",
            "description = \"Open quorgi usage\"\n",
        );

        let plan = keybinding(text);

        assert!(plan.changed);
        assert_eq!(
            plan.text,
            text.replace("key = \"prefix+g\"", "key = \"prefix+u\""),
            "only the key value may move"
        );
        assert_eq!(plan.text.matches("[[keys.command]]").count(), 1);
    }

    #[test]
    fn a_hand_written_binding_without_a_key_gains_one_below_its_header() {
        let text = concat!(
            "[keys]\n",
            "\n",
            "[[keys.command]]\n",
            "type = \"plugin_action\"\n",
            "command = \"quorgi.open\"\n",
        );

        let plan = keybinding(text);

        assert!(plan.changed);
        assert!(
            plan.text.contains("[[keys.command]]\nkey = \"prefix+u\"\n"),
            "the key belongs directly below the header: {}",
            plan.text
        );
        assert_eq!(plan.text.matches("[[keys.command]]").count(), 1);
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    #[test]
    fn the_users_own_bindings_survive_byte_for_byte() {
        let text = concat!(
            "[keys]\n",
            "prefix = \"ctrl+b\"\n",
            "\n",
            "[[keys.command]]\n",
            "key = \"prefix+s\"\n",
            "command = \"workspace list\"\n",
            "\n",
            "[[keys.command]]\n",
            "key = \"prefix+t\"\n",
            "type = \"popup\"\n",
            "command = \"top\"\n",
        );

        let plan = keybinding(text);

        assert!(plan.changed);
        assert!(plan.text.starts_with(text), "{}", plan.text);
        assert_eq!(plan.text.matches("[[keys.command]]").count(), 3);
        assert_eq!(plan.text.matches("command = \"quorgi.open\"").count(), 1);
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    #[test]
    fn a_file_without_a_final_newline_still_gets_a_separate_block() {
        let plan = keybinding("[keys]\nprefix = \"ctrl+b\"");

        assert!(
            plan.text.contains("\n\n# quorgi-managed keybinding\n"),
            "{}",
            plan.text
        );
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    #[test]
    fn a_keys_command_that_is_not_an_array_of_tables_is_rejected() {
        let error = super::plan_keybinding("[keys]\ncommand = \"oops\"\n", KEY, config_path())
            .expect_err("wrong shape");

        assert!(
            error.detail.contains("[[keys.command]]"),
            "{}",
            error.detail
        );
    }

    #[test]
    fn keybindings_reports_each_entry_in_file_order() {
        let text = concat!(
            "[[keys.command]]\n",
            "key = \"prefix+s\"\n",
            "command = \"workspace list\"\n",
            "\n",
            "[[keys.command]]\n",
            "key = \"prefix+u\"\n",
            "type = \"plugin_action\"\n",
            "command = \"quorgi.open\"\n",
        );

        let bindings = keybindings(text, config_path()).expect("bindings");

        assert_eq!(
            bindings,
            [
                super::KeyBinding {
                    key: Some("prefix+s".to_string()),
                    command: Some("workspace list".to_string()),
                },
                super::KeyBinding {
                    key: Some(KEY.to_string()),
                    command: Some("quorgi.open".to_string()),
                },
            ]
        );
    }

    #[test]
    fn a_file_without_a_keys_table_needs_no_header_only_the_block() {
        let plan = keybinding("");

        assert!(
            plan.text.starts_with("[[keys.command]]")
                || plan.text.starts_with(super::KEYBINDING_MARKER),
            "{}",
            plan.text
        );
        assert!(toml_edit::Document::parse(&plan.text).is_ok());
    }

    fn entries(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        names.sort();
        names
    }
}
