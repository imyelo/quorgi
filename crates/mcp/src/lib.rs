//! The quorgi MCP surface: three tools, answered over stdio.
//!
//! A model context protocol host launches `quorgi mcp` and speaks JSON-RPC 2.0 to it,
//! one message per line on stdin and stdout. Every request is answered by calling the
//! use cases in this process: nothing is spawned and no ledger is parsed (ADR-0011).
//!
//! The server speaks both protocol eras it can meet. Up to revision 2025-11-25 a
//! client opens with `initialize`; from 2026-07-28 it states its protocol version in
//! each request's `_meta` and may ask `server/discover`. The server keeps no session
//! state, so a request is answered from what it carries, in whatever order it arrives.
//!
//! What is here is protocol only: framing, lifecycle, errors and the shape of a
//! result. What a tool answers comes from a [`Backend`]; [`tools::AppTools`] is the
//! one backed by the `quorgi` use cases.

mod server;

pub mod tools;

pub use server::serve;
pub use tools::AppTools;

/// How the server names itself: `serverInfo` in every era.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

/// A tool that ran and could not answer.
///
/// This is a tool execution error, which the protocol reports inside the result with
/// `isError: true` so the model can read it and correct itself. It is never a
/// JSON-RPC error: those are for a request the server could not understand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolError {
    /// What went wrong, in the words a model can act on.
    pub message: String,
    /// The document that exists despite the failure, if there is one: `refresh_usage`
    /// still returns the envelope when some accounts did not refresh. It is the same
    /// text a successful call returns.
    pub data: Option<String>,
}

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(message: impl Into<String>, data: String) -> Self {
        Self {
            message: message.into(),
            data: Some(data),
        }
    }
}

/// The three tools, with no protocol around them.
///
/// Each returns the document the CLI prints for the same question, as the text the
/// CLI prints it: a host that reads `quorgi get --json` and one that calls a tool
/// see the same numbers in the same shape. The document is JSON; [`serve`] parses it
/// once more to fill `structuredContent`.
pub trait Backend {
    /// What `quorgi accounts list --json` prints.
    fn list_accounts(&self) -> Result<String, ToolError>;

    /// What `quorgi get [<account>] --json` prints.
    fn get_usage(&self, account: Option<&str>) -> Result<String, ToolError>;

    /// What `quorgi refresh [<account>] --json` prints. A tool error carries that
    /// same envelope as [`ToolError::data`] when any account did not refresh.
    fn refresh_usage(&self, account: Option<&str>) -> Result<String, ToolError>;
}
