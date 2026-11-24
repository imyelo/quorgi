//! The three tools: their names and contracts, and the backend that answers them
//! from the `quorgi` use cases.
//!
//! This file is the whole of the tool surface: the table `tools/list` publishes, the
//! instructions a host shows a model once, and [`AppTools`], the [`Backend`] backed by
//! [`quorgi::App`]. It decides nothing about the protocol — `server` owns framing and
//! the shape of a result — and nothing about a provider: it parses one argument, calls
//! a use case and returns the document the CLI prints for the same question (ADR-0011).
//!
//! The app is opened on every call rather than once when the server starts. A config
//! edited while a host is running applies to the next tool call, exactly as it applies
//! to the next CLI invocation; and a broken config is a tool error a model can read,
//! not a server that fails to start and leaves the host with one failed handshake.

use crate::{Backend, ToolError};

/// One tool as `tools/list` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// The one argument a tool takes, if any: a string naming an account.
    pub argument: Option<&'static str>,
}

/// The tools, in the order `tools/list` names them.
pub const TOOLS: [Tool; 3] = [
    Tool {
        name: "list_accounts",
        description: "List the accounts quorgi is configured to observe: id, label, \
                      provider, whether it is enabled, and where its credential is read \
                      from. Reads the configuration only; no provider is asked.",
        argument: None,
    },
    Tool {
        name: "get_usage",
        description: "Return the usage snapshot of one account, or of every enabled \
                      account: plan, quota windows with used and remaining shares and \
                      when they reset, balances, reset cards, and how the last refresh \
                      went. Answers from the stored snapshot while it is fresh and asks \
                      the provider only when a refresh is due.",
        argument: Some("account"),
    },
    Tool {
        name: "refresh_usage",
        description: "Ask the provider for fresh numbers now, for one account or every \
                      enabled account, and return the same shape as get_usage. Unlike \
                      get_usage this ignores the failure backoff. It still respects a \
                      configured precondition: on an untrusted network the refresh is \
                      held and reported as such. The call reports an error when an \
                      account did not refresh, and still returns its snapshot with the \
                      status and the reason.",
        argument: Some("account"),
    },
];

/// The one argument a tool takes, as the schema describes it.
const ACCOUNT_DESCRIPTION: &str =
    "An account id as list_accounts reports it. Omit it for every enabled account.";

/// The JSON Schema for one tool's `arguments`, in the shape `tools/list` carries it.
pub fn input_schema(tool: &Tool) -> serde_json::Value {
    let mut properties = serde_json::Map::new();
    if let Some(argument) = tool.argument {
        properties.insert(
            argument.to_string(),
            serde_json::json!({"type": "string", "description": ACCOUNT_DESCRIPTION}),
        );
    }

    serde_json::json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    })
}

/// What a model should know before it calls anything, once per server.
pub const INSTRUCTIONS: &str = "quorgi reads the quota, balances and reset times of the \
    AI subscriptions configured on this machine. It invents no number and reads \
    credentials only. Every answer is a snapshot: `observed_at` is when the provider \
    last answered, `age_secs` how long ago that was, and `status` says how the last \
    refresh went — anything other than `ok` explains itself in `error.message`. Call \
    `list_accounts` once to learn the account ids, then `get_usage` with no arguments \
    for every enabled account.";

/// [`Backend`] over the `quorgi` use cases.
pub struct AppTools<'a> {
    open: Box<dyn Fn() -> Result<quorgi::App, quorgi::StartupProblem> + 'a>,
    client: Box<dyn Fn() -> Result<Box<dyn quorgi::HttpClient>, String> + 'a>,
    verbose: bool,
    log: Box<dyn Fn(&str) + 'a>,
}

impl<'a> AppTools<'a> {
    pub fn new(
        open: impl Fn() -> Result<quorgi::App, quorgi::StartupProblem> + 'a,
        client: impl Fn() -> Result<Box<dyn quorgi::HttpClient>, String> + 'a,
        verbose: bool,
        log: impl Fn(&str) + 'a,
    ) -> Self {
        Self {
            open: Box::new(open),
            client: Box::new(client),
            verbose,
            log: Box::new(log),
        }
    }

    /// The app, or a tool error carrying the startup message and the command to run.
    fn app(&self) -> Result<quorgi::App, ToolError> {
        (self.open)().map_err(problem_error)
    }

    /// The per-account loop both usage tools share: accounts, a live client, then the
    /// reports and the flag that says an explicit run did not finish.
    ///
    /// Every diagnostic line `query` hands over goes to the log, whether or not
    /// `verbose` is set; `verbose` only decides how many lines it generates. That is
    /// what the CLI's `gather` does, and it keeps those lines off stdout.
    fn query(
        &self,
        account: Option<&str>,
        trigger: quorgi::Trigger,
    ) -> Result<(Vec<quorgi::Report>, bool), ToolError> {
        let app = self.app()?;
        let accounts = app
            .accounts(account)
            .map_err(|error| ToolError::new(quorgi::redact(&error.to_string())))?;
        let client = (self.client)()
            .map_err(|error| ToolError::new(format!("cannot prepare the HTTP client: {error}")))?;

        app.query(
            &accounts,
            Some(&*client),
            trigger,
            self.verbose,
            &mut |_report, lines| {
                for line in lines {
                    (self.log)(line);
                }
            },
        )
        .map_err(|error| ToolError::new(quorgi::redact(&error.to_string())))
    }
}

impl Backend for AppTools<'_> {
    fn list_accounts(&self) -> Result<String, ToolError> {
        let app = self.app()?;
        Ok(quorgi::render_list_json(&app.account_views()))
    }

    fn get_usage(&self, account: Option<&str>) -> Result<String, ToolError> {
        let (reports, _) = self.query(account, quorgi::Trigger::Implicit)?;
        Ok(quorgi::envelope_json(&reports))
    }

    fn refresh_usage(&self, account: Option<&str>) -> Result<String, ToolError> {
        let (reports, failed) = self.query(account, quorgi::Trigger::Explicit)?;
        let envelope = quorgi::envelope_json(&reports);

        if !failed {
            return Ok(envelope);
        }

        // The flag the CLI turns into exit 1. The document still goes back with the
        // error, so a model keeps every number while it reads why one account failed.
        let refused: Vec<String> = reports
            .iter()
            .filter(|report| report.snapshot.status != quorgi::Status::Ok)
            .map(|report| match &report.snapshot.error {
                Some(error) => format!(
                    "{} is {}: {}",
                    report.snapshot.account,
                    report.snapshot.status.as_str(),
                    error.message
                ),
                None => format!(
                    "{} is {}",
                    report.snapshot.account,
                    report.snapshot.status.as_str()
                ),
            })
            .collect();

        Err(ToolError::with_data(
            quorgi::redact(&refused.join("; ")),
            envelope,
        ))
    }
}

/// A startup failure as one message a model reads: what happened, then what to run.
///
/// The CLI's `fail_problem` prints the same lines to stderr, one per line; a tool
/// result has one text field, so they are joined and redacted once.
fn problem_error(problem: quorgi::StartupProblem) -> ToolError {
    ToolError::new(quorgi::redact(&problem.lines().join("\n")))
}
