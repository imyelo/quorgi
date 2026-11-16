//! Why quorgi could not start, in the words each surface needs.
//!
//! Herdr shows a surface's stdout and nothing else: a tab bar slot holds one line,
//! and a popup is a terminal a person looks at. A failure that reached only stderr
//! therefore reached nobody, and both surfaces went blank — so a startup failure is a
//! value here, not an exit code. It carries three things because three readers want
//! different amounts of it: a phrase short enough for a tab cell, the whole message for
//! a person, and the one command that fixes it.
//!
//! The value is deliberately not an error type: it is never `?`-propagated into a
//! runtime, it is worded by whichever surface asked.

/// A reason quorgi cannot start, and what fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupProblem {
    /// A diagnosis a tab bar cell can carry: `invalid config`.
    short: &'static str,
    /// What happened, newlines included — the text `error:` prints first.
    message: String,
    /// The command that fixes it, as it is written in a tab slot: `quorgi doctor`.
    fix: &'static str,
}

impl StartupProblem {
    /// One problem: the tab-sized phrase, the message to read, and the command to run.
    pub fn new(short: &'static str, message: impl Into<String>, fix: &'static str) -> Self {
        Self {
            short,
            message: message.into(),
            fix,
        }
    }

    /// The phrase for a surface that has one cell to say what went wrong.
    ///
    /// Read by the pane, which heads its error screen with it; the tab bar takes the
    /// whole [`StartupProblem::line`] instead.
    #[allow(dead_code)] // the pane's error screen is the reader
    pub fn short(&self) -> &'static str {
        self.short
    }

    /// The whole message, newlines included.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The command that fixes it, as it is written in a tab slot: `quorgi doctor`.
    pub fn fix(&self) -> &'static str {
        self.fix
    }

    /// The one line a surface with a single line prints.
    ///
    /// The diagnosis comes first because a tab slot can cut the line's tail, and a hint
    /// without the reason it belongs to says nothing. The command loses its binary name
    /// here — `doctor`, not `quorgi doctor` — because the line's own prefix already says
    /// `quorgi` and a tab slot is 32 cells by default: the fix has to survive in it.
    pub fn line(&self) -> String {
        let command = self.fix.strip_prefix("quorgi ").unwrap_or(self.fix);
        format!("quorgi: {} · {}", self.short, command)
    }

    /// The lines a person reads when there is room: the message, then the fix.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.message().lines().map(str::to_string).collect();
        lines.push(format!("hint: run {}", self.fix()));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::StartupProblem;

    fn invalid_config() -> StartupProblem {
        StartupProblem::new(
            "invalid config",
            "invalid config\n  path: /tmp/config.toml\n  line: 3",
            "quorgi doctor",
        )
    }

    #[test]
    fn a_single_line_keeps_the_diagnosis_and_the_fix() {
        assert_eq!(invalid_config().line(), "quorgi: invalid config · doctor");
    }

    #[test]
    fn the_message_keeps_its_own_shape_and_the_fix_is_the_last_line() {
        assert_eq!(
            invalid_config().lines(),
            vec![
                "invalid config",
                "  path: /tmp/config.toml",
                "  line: 3",
                "hint: run quorgi doctor",
            ]
        );
    }
}
