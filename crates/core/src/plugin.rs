//! The Herdr plugin manifest that turns `quorgi pane` into a popup.
//!
//! Herdr installs a local plugin by reading one `herdr-plugin.toml` from a
//! directory; there is no package to build and no file to copy. The manifest is
//! generated, never hand-edited, so its content is a pure function of the binary
//! path and the `[pane]` size — that is what makes `setup --apply` idempotent.
//!
//! Two rules come from Herdr 0.9.5 itself and are not guesses: plugin and entry
//! ids must not contain dots (the dot separates `plugin_id.action_id`), and a
//! pane or action `command` is an argv array that is executed without a shell.
//! That is why the pane command names this binary by absolute path: Herdr runs it
//! with a nearly empty environment, where `PATH` cannot be trusted.

use std::path::Path;

use crate::config::{PaneConfig, PaneSize};

/// The plugin id; also the prefix of every action id Herdr can invoke.
pub const ID: &str = "quorgi";

/// The name Herdr shows in `plugin list`.
pub const NAME: &str = "quorgi";

/// The version Herdr records, taken from the crate so it can never drift.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The Herdr release the manifest is written for. A newer value makes Herdr
/// refuse the plugin, so this only moves when the shapes below do.
pub const MIN_HERDR_VERSION: &str = "0.9.5";

/// The directory `setup` writes by default, under quorgi's config directory.
pub const DIRECTORY: &str = "herdr-plugin";

/// The one file Herdr needs inside that directory.
pub const MANIFEST_FILE: &str = "herdr-plugin.toml";

/// The pane entrypoint id; `herdr plugin pane open --entrypoint pane` names it.
pub const PANE_ID: &str = "pane";

/// The action id; with the plugin id it becomes `quorgi.open`.
pub const ACTION_ID: &str = "open";

/// The keybinding command Herdr invokes: `plugin_id.action_id`.
pub const ACTION_COMMAND: &str = "quorgi.open";

/// The Herdr key prefix plus the one key this plugin claims.
///
/// `prefix+g` would be the obvious mnemonic, but Herdr 0.9.5 binds `prefix+g` to its
/// own `goto`, and the built-in wins: a plugin binding on the same key never fires.
/// `prefix+u` is one of the three free letters in that release (`u`, `f`, `i`).
pub const KEY: &str = "prefix+u";

/// The `prefix+…` keys Herdr 0.9.5 already binds itself.
///
/// Measured against the 0.9.5 binary: every `prefix+<letter>` except `u`, `f` and `i`,
/// plus the chords below. This list is deliberately only what was measured — a key
/// missing here is reported as free, so adding guesses would turn doctor's `ok` into
/// a promise the release does not make.
pub const BUILTIN_KEYS: &[&str] = &[
    "prefix+a",
    "prefix+b",
    "prefix+c",
    "prefix+e",
    "prefix+g",
    "prefix+h",
    "prefix+j",
    "prefix+k",
    "prefix+l",
    "prefix+m",
    "prefix+n",
    "prefix+o",
    "prefix+p",
    "prefix+q",
    "prefix+r",
    "prefix+s",
    "prefix+t",
    "prefix+v",
    "prefix+w",
    "prefix+x",
    "prefix+z",
    "prefix+1",
    "prefix+2",
    "prefix+3",
    "prefix+4",
    "prefix+5",
    "prefix+6",
    "prefix+7",
    "prefix+8",
    "prefix+9",
    "prefix+tab",
    "prefix+shift+tab",
    "prefix+minus",
    "prefix+shift+x",
    "prefix+shift+w",
    "prefix+shift+t",
    "prefix+shift+r",
    "prefix+shift+p",
    "prefix+shift+n",
    "prefix+shift+g",
    "prefix+shift+d",
    "prefix+shift+h",
    "prefix+shift+j",
    "prefix+shift+k",
    "prefix+shift+l",
    "prefix+shift+1",
    "prefix+alt+g",
    "prefix+alt+1",
    "prefix+ctrl+k",
];

/// Whether Herdr 0.9.5 binds `key` to one of its own commands.
pub fn is_builtin_key(key: &str) -> bool {
    BUILTIN_KEYS.contains(&key)
}

/// What the keybinding list shows next to the key.
pub const KEY_DESCRIPTION: &str = "Open quorgi usage";

/// The popup width when `[pane] width` is not written, in terminal cells.
///
/// Cells, not a percentage: the ledger is a fixed 80-cell table, so a share of a wide
/// terminal would spend most of the popup on blank margins. 84 is those 80 cells plus
/// two blank cells on each side of the frame. Herdr clamps the value to the terminal,
/// so a narrow window still gets a smaller popup — and then the card fallback.
pub const DEFAULT_WIDTH: &str = "84";

/// The popup height when `[pane] height` is not written, in terminal cells.
///
/// Cells for the same reason as [`DEFAULT_WIDTH`]: the number of rows the ledger
/// needs does not grow with the terminal. This is the manifest's fallback — a direct
/// `plugin pane open` and a `quorgi open` that cannot measure use it. `quorgi open`
/// otherwise asks Herdr for the height the stored accounts need. Herdr counts the
/// popup's border, so 29 outer rows are 27 rows in the pane: the six accounts as they
/// read today need 25 table rows, the frame keeps one blank row between that table and
/// the footer, and the footer takes the last row. Herdr clamps it as it does the width.
pub const DEFAULT_HEIGHT: &str = "29";

/// The complete `herdr-plugin.toml` body.
///
/// The pane and action argv arrays are the only values that depend on the host:
/// the pane runs this binary, and the action opens the pane through Herdr itself.
pub fn manifest(binary: &Path, pane: &PaneConfig) -> String {
    let command = format!(
        "[\"{}\", \"{}\"]",
        quote(&binary.to_string_lossy()),
        PANE_ID
    );
    let action = format!(
        "[\"{}\", \"{}\"]",
        quote(&binary.to_string_lossy()),
        ACTION_ID
    );

    format!(
        "# Generated by `quorgi setup`; edit quorgi's [pane] config instead.\n\
         id = \"{ID}\"\n\
         name = \"{NAME}\"\n\
         version = \"{VERSION}\"\n\
         min_herdr_version = \"{MIN_HERDR_VERSION}\"\n\
         description = \"AI subscription quotas and balances\"\n\
         \n\
         [[panes]]\n\
         id = \"{PANE_ID}\"\n\
         title = \"quorgi\"\n\
         placement = \"popup\"\n\
         width = {width}\n\
         height = {height}\n\
         command = {command}\n\
         \n\
         [[actions]]\n\
         id = \"{ACTION_ID}\"\n\
         title = \"Open quorgi\"\n\
         contexts = [\"global\"]\n\
         command = {action}\n",
        width = size(pane.width.as_ref(), DEFAULT_WIDTH),
        height = size(pane.height.as_ref(), DEFAULT_HEIGHT),
    )
}

/// The effective popup key: `[pane] key` when configured, else the default.
pub fn binding_key(pane: &PaneConfig) -> &str {
    pane.key.as_deref().unwrap_or(KEY)
}

/// The effective popup width, as TOML: cells or a quoted percentage.
pub fn width(pane: &PaneConfig) -> String {
    size(pane.width.as_ref(), DEFAULT_WIDTH)
}

/// The effective popup height, as TOML.
pub fn height(pane: &PaneConfig) -> String {
    size(pane.height.as_ref(), DEFAULT_HEIGHT)
}

/// The effective width as a person reads it, for the dry run.
pub fn width_label(pane: &PaneConfig) -> String {
    label(pane.width.as_ref(), DEFAULT_WIDTH)
}

/// The effective height as a person reads it, for the dry run.
pub fn height_label(pane: &PaneConfig) -> String {
    label(pane.height.as_ref(), DEFAULT_HEIGHT)
}

/// Cells stay numbers; percentages stay strings, the way Herdr reads them.
fn size(size: Option<&PaneSize>, default: &str) -> String {
    match size {
        Some(PaneSize::Cells(cells)) => cells.to_string(),
        Some(PaneSize::Percent(text)) => format!("\"{text}\""),
        // A default is always cells, so it is written bare: quoting it would ask
        // Herdr for a percentage of the terminal.
        None => default.to_string(),
    }
}

fn label(size: Option<&PaneSize>, default: &str) -> String {
    match size {
        Some(PaneSize::Cells(cells)) => cells.to_string(),
        Some(PaneSize::Percent(text)) => text.clone(),
        None => default.to_string(),
    }
}

/// Escapes a TOML basic string, which is what every generated value uses.
pub(crate) fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                out.push_str(&format!("\\u{:04X}", character as u32));
            }
            character => out.push(character),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{ACTION_COMMAND, KEY, MANIFEST_FILE, MIN_HERDR_VERSION, VERSION, manifest, quote};
    use crate::config::{PaneConfig, PaneSize};

    const BINARY: &str = "/opt/quorgi/bin/quorgi";

    fn generated(pane: &PaneConfig) -> String {
        manifest(Path::new(BINARY), pane)
    }

    #[test]
    fn the_manifest_declares_every_field_herdr_requires() {
        let text = generated(&PaneConfig::default());

        for line in [
            "id = \"quorgi\"",
            "name = \"quorgi\"",
            &format!("version = \"{VERSION}\""),
            &format!("min_herdr_version = \"{MIN_HERDR_VERSION}\""),
            "[[panes]]",
            "id = \"pane\"",
            "title = \"quorgi\"",
            "placement = \"popup\"",
            "width = 84",
            "height = 29",
            "[[actions]]",
            "id = \"open\"",
            "title = \"Open quorgi\"",
            "contexts = [\"global\"]",
        ] {
            assert!(text.contains(line), "{line} missing from:\n{text}");
        }
        assert!(toml_edit::Document::parse(text).is_ok());
    }

    #[test]
    fn no_id_contains_a_dot() {
        let text = generated(&PaneConfig::default());

        for line in text
            .lines()
            .filter(|line| line.trim_start().starts_with("id = "))
        {
            let id = line.split('"').nth(1).expect("a quoted id");
            assert!(!id.contains('.'), "Herdr splits ids on dots: {id}");
        }
        assert!(
            ACTION_COMMAND.contains('.'),
            "the action reference must be qualified"
        );
    }

    #[test]
    fn the_pane_command_is_an_absolute_argv_pair() {
        let text = generated(&PaneConfig::default());

        assert!(
            text.contains(&format!("command = [\"{BINARY}\", \"pane\"]\n")),
            "{text}"
        );
        assert!(
            !text.contains(&format!("command = \"{BINARY} pane\"")),
            "Herdr runs argv arrays, never a shell string: {text}"
        );
    }

    #[test]
    fn the_action_opens_the_pane_through_quorgi_open() {
        let text = generated(&PaneConfig::default());
        let expected = format!("command = [\"{BINARY}\", \"open\"]");

        assert!(text.contains(&expected), "{text}");
    }

    #[test]
    fn a_default_popup_size_is_written_as_cells_not_as_a_share() {
        let text = generated(&PaneConfig::default());

        // Bare numbers: a quoted `"84"` would ask Herdr for a percentage instead.
        assert!(text.contains("\nwidth = 84\n"), "{text}");
        assert!(text.contains("\nheight = 29\n"), "{text}");
        assert!(!text.contains("\"84\""), "{text}");
        assert!(!text.contains("\"29\""), "{text}");
    }

    #[test]
    fn configured_sizes_replace_the_defaults() {
        let pane = PaneConfig {
            width: Some(PaneSize::Cells(110)),
            height: Some(PaneSize::Percent("55%".to_string())),
            ..PaneConfig::default()
        };

        let text = generated(&pane);

        assert!(text.contains("width = 110\n"), "{text}");
        assert!(text.contains("height = \"55%\"\n"), "{text}");
        assert!(!text.contains("width = 84"), "{text}");
        assert!(toml_edit::Document::parse(text).is_ok());
    }

    #[test]
    fn the_default_key_is_one_herdr_does_not_bind() {
        assert_eq!(KEY, "prefix+u");
        assert!(
            !super::is_builtin_key(KEY),
            "the default must be a free key, or setup would lose to a built-in"
        );
        for free in ["prefix+u", "prefix+f", "prefix+i"] {
            assert!(!super::is_builtin_key(free), "{free} was measured as free");
        }
        for taken in ["prefix+g", "prefix+a", "prefix+tab", "prefix+ctrl+k"] {
            assert!(super::is_builtin_key(taken), "{taken} is a default");
        }
    }

    #[test]
    fn a_configured_key_overrides_the_default() {
        let configured = PaneConfig {
            key: Some("alt+o".to_string()),
            ..PaneConfig::default()
        };

        assert_eq!(super::binding_key(&configured), "alt+o");
        assert_eq!(super::binding_key(&PaneConfig::default()), KEY);
    }

    #[test]
    fn the_manifest_name_is_the_one_setup_writes() {
        assert_eq!(MANIFEST_FILE, "herdr-plugin.toml");
    }

    #[test]
    fn a_path_with_quotes_is_escaped_as_a_toml_string() {
        let text = manifest(
            Path::new("/tmp/odd \"path\"/quorgi"),
            &PaneConfig::default(),
        );

        assert!(
            text.contains("command = [\"/tmp/odd \\\"path\\\"/quorgi\", \"pane\"]"),
            "{text}"
        );
        assert!(toml_edit::Document::parse(text).is_ok());
    }

    #[test]
    fn generating_twice_produces_the_same_bytes() {
        let pane = PaneConfig::default();

        assert_eq!(generated(&pane), generated(&pane));
    }

    #[test]
    fn quoting_matches_toml_basic_strings() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote("a\"b"), "a\\\"b");
        assert_eq!(quote("a\\b"), "a\\\\b");
        assert_eq!(quote("a\nb"), "a\\nb");
    }
}
