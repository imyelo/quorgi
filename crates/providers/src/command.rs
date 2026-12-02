//! The local-process seam one adapter depends on.
//!
//! A vendor's own CLI is sometimes the only honest source of its numbers: the Antigravity
//! CLI refreshes its own token, and the service behind it answers a client fingerprint
//! nothing else has. An adapter builds an invocation and reads what came back; it never
//! touches [`std::process`] itself. Production runs a real child, a test passes a stub,
//! and that is what lets the adapter be tested without the vendor's binary installed.
//!
//! A child is bounded twice. The invocation states its own deadline, and a process that
//! outlives it is killed rather than waited on: the Antigravity CLI waits a full minute
//! for an interactive login when it is signed out, which no refresh may inherit.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

use wait_timeout::ChildExt;

/// One child process an adapter wants run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    /// Environment pairs set on the child, in addition to the inherited environment.
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
}

impl Invocation {
    pub fn new<I, S>(program: impl Into<String>, args: I, timeout: Duration) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            timeout,
        }
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }
}

/// What a child produced.
///
/// A non-zero exit is still an [`Output`]: the adapter decides what a refusal means, and
/// the vendor CLI reports some failures with exit 0 and an error in the JSON it printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn succeeded(&self) -> bool {
        self.status == Some(0)
    }
}

/// A child that never produced an [`Output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    /// The program could not be started at all: absent from `PATH`, or not executable.
    Missing(String),
    /// The program outlived its invocation's deadline and was killed.
    Timeout,
    /// The wait itself failed, which is a broken pipe rather than a slow program.
    Failed(String),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(detail) => write!(formatter, "cannot start the program: {detail}"),
            Self::Timeout => formatter.write_str("the program did not answer in time"),
            Self::Failed(detail) => write!(formatter, "cannot run the program: {detail}"),
        }
    }
}

impl std::error::Error for CommandError {}

/// What an adapter runs. One call is one process: no retries, no shell.
pub trait Runner {
    fn run(&self, invocation: &Invocation) -> Result<Output, CommandError>;
}

/// The production runner: `std::process`, a closed stdin, and a deadline.
///
/// Stdin is closed rather than inherited. A signed-out CLI otherwise blocks on a
/// "paste the authorization code here" prompt that no refresh can answer.
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, invocation: &Invocation) -> Result<Output, CommandError> {
        let mut command = Command::new(&invocation.program);
        command
            .args(&invocation.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in &invocation.env {
            command.env(name, value);
        }

        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CommandError::Missing(error.to_string())
            } else {
                CommandError::Failed(error.to_string())
            }
        })?;

        let waited = child
            .wait_timeout(invocation.timeout)
            .map_err(|error| CommandError::Failed(error.to_string()))?;

        let Some(status) = waited else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CommandError::Timeout);
        };

        // Read after the child is gone: both streams are small (a quota answer is a few
        // kilobytes) and a pipe nobody drains cannot fill once its writer has exited.
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        if let Some(mut stream) = child.stdout.take() {
            let _ = stream.read_to_end(&mut stdout);
        }
        if let Some(mut stream) = child.stderr.take() {
            let _ = stream.read_to_end(&mut stderr);
        }

        Ok(Output {
            status: status.code(),
            stdout,
            stderr,
        })
    }
}
