//! `quorgi mcp`: the three tools, answered over stdio.
//!
//! A host launches this command and speaks JSON-RPC 2.0 to it, one message per line:
//! stdout carries protocol messages and nothing else, stderr carries diagnostics. The
//! process ends when the host closes stdin, and that is `0` — a host shutting the server
//! down is not a failure.
//!
//! What stays here is what a surface alone can answer: the one flag, the locked streams,
//! the exit codes, and the one way this process builds an HTTP client. Which accounts
//! exist and what a tool answers is `quorgi_mcp::tools`, which calls the same use cases
//! the CLI does (ADR-0011). The app is opened per tool call, so a config edited while
//! the host runs applies to the next call, and a broken config is a tool error instead
//! of a server that cannot start.

use std::io;
use std::process::ExitCode;

use quorgi::{App, HttpClient, ReqwestClient};
use quorgi_mcp::{AppTools, ServerInfo};

pub fn run(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut verbose = false;

    for argument in arguments {
        match argument.as_str() {
            "--verbose" => verbose = true,
            flag if flag.starts_with('-') => {
                return crate::usage_error(&format!("unknown option \"{flag}\""));
            }
            other => {
                return crate::usage_error(&format!("mcp takes no arguments (got \"{other}\")"));
            }
        }
    }

    let tools = AppTools::new(
        App::open,
        || {
            ReqwestClient::new()
                .map(|client| Box::new(client) as Box<dyn HttpClient>)
                .map_err(|error| error.to_string())
        },
        verbose,
        |line| eprintln!("{line}"),
    );
    let info = ServerInfo {
        name: "quorgi".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    };

    // Locking the streams for the life of the server keeps every message on one line
    // and every byte in order; the lock also means nothing else in this process can
    // write to stdout behind the protocol's back.
    let stdin = io::stdin();
    let stdout = io::stdout();

    match quorgi_mcp::serve(stdin.lock(), stdout.lock(), &tools, &info) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
