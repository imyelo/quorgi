//! The stdio loop: one line in, at most one line out.
//!
//! A host pipes JSON-RPC messages to stdin, one per line, and expects one line per
//! request on stdout. Anything else written there is a protocol error, so this file
//! writes replies and nothing else: diagnostics belong to stderr.
//!
//! Reading goes through `read_until` rather than `lines` for two reasons. A line that
//! is not UTF-8 must cost that line and not the stream, and the last line before end
//! of input may carry no newline at all.
//!
//! Each reply is flushed before the next message is read: the two processes share no
//! other signal, so a reply left in a buffer looks like a hang. No state is kept
//! between messages; [`protocol`] decides everything from the message it is given.

mod protocol;

use std::io::{self, BufRead, Write};

use crate::{Backend, ServerInfo};

/// Reads JSON-RPC messages until `input` ends, answering each request on `output`.
pub fn serve<R: BufRead, W: Write, B: Backend>(
    input: R,
    output: W,
    backend: &B,
    info: &ServerInfo,
) -> io::Result<()> {
    let mut input = input;
    let mut output = output;
    let mut line = Vec::new();

    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            // End of input is how the host says it is done with the server.
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }

        strip_ending(&mut line);
        if line.is_empty() {
            continue;
        }

        let Some(reply) = protocol::reply(&line, backend, info) else {
            continue;
        };

        serde_json::to_writer(&mut output, &reply).map_err(io::Error::other)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
}

/// Drops the `\n` that ended the line and a `\r` before it, so a client that speaks
/// CRLF is read like any other.
fn strip_ending(line: &mut Vec<u8>) {
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
}
