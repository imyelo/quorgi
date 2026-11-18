//! What public address the machine queries from.
//!
//! An echo endpoint answers one request with the address it saw, and nothing
//! else: one GET, a trim and an `IpAddr` parse is the whole protocol. A body
//! that is not the bare address — JSON such as postman-echo's `{"ip": "…"}`,
//! HTML, anything structured — fails that endpoint, with the reason naming
//! it and previewing what it did answer. Endpoints that wrap the address in
//! a format are not supported, for the defaults and for a configured one alike:
//! pick or run one that answers plain text.
//!
//! The config may name one endpoint, which then replaces the defaults: a network
//! that cannot reach the well-known services names its own, and a test names its
//! local stub. Without one, the defaults are tried in order and the first
//! parseable answer wins.
//!
//! Nothing about an account or a credential is sent — the endpoint's function is to
//! learn the address, and that is all this build tells it. Failures are collected,
//! not retried per endpoint: one call is one request, and the caller decides what an
//! unknown address means (the precondition treats it as a hold).

use std::net::IpAddr;
use std::time::Duration;

use crate::http::{HttpClient, HttpError, HttpRequest, ReqwestClient, USER_AGENT};

/// Echo endpoints tried, in order, when the config names none.
///
/// HTTPS only, and text-only answers: every one of these replies with the address
/// and nothing else.
pub const DEFAULT_ENDPOINTS: &[&str] = &[
    "https://api.ipify.org",
    "https://api.ip.sb/ip",
    "https://ifconfig.me/ip",
];

/// How long one echo endpoint is given.
///
/// A precondition check sits in front of a refresh a person is waiting for, so it may
/// not spend an adapter's 20 s budget. Build the client with
/// [`client`], or pass this to [`ReqwestClient::with_timeout`].
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// The client a public-IP lookup talks through: [`TIMEOUT`] per request.
pub fn client() -> Result<ReqwestClient, HttpError> {
    ReqwestClient::with_timeout(TIMEOUT)
}

/// The machine's public address, or why no endpoint answered with one.
///
/// A configured `endpoint` replaces [`DEFAULT_ENDPOINTS`] rather than joining them —
/// one URL, not a list. The error is a summary of every attempt, for a log or a
/// diagnosis; the verdict's wording belongs to the caller.
pub fn public_ip(http: &dyn HttpClient, endpoint: Option<&str>) -> Result<IpAddr, String> {
    let endpoints: Vec<&str> = match endpoint {
        Some(endpoint) => vec![endpoint],
        None => DEFAULT_ENDPOINTS.to_vec(),
    };

    let mut failures = Vec::with_capacity(endpoints.len());
    for endpoint in endpoints {
        match fetch(http, endpoint) {
            Ok(address) => return Ok(address),
            Err(reason) => failures.push(format!("{endpoint}: {reason}")),
        }
    }

    Err(format!(
        "no echo endpoint answered ([{}])",
        failures.join("; ")
    ))
}

/// One endpoint's answer, read as an address.
fn fetch(http: &dyn HttpClient, url: &str) -> Result<IpAddr, String> {
    let request = HttpRequest::get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "text/plain");
    let response = http.execute(&request).map_err(|error| error.to_string())?;

    if !(200..300).contains(&response.status) {
        return Err(format!("answered HTTP {}", response.status));
    }

    let text = std::str::from_utf8(&response.body)
        .map_err(|_| "answered text that is not UTF-8".to_string())?;
    let answer = text.trim();
    answer.parse::<IpAddr>().map_err(|_| {
        format!(
            "answered something that is not an IP address: {}",
            preview(answer)
        )
    })
}

/// The first part of an unreadable answer, on one line, for a message.
fn preview(answer: &str) -> String {
    const LIMIT: usize = 48;

    let mut preview = String::new();
    for (index, character) in answer.chars().enumerate() {
        if index == LIMIT {
            preview.push_str("...");
            break;
        }
        preview.push(if character.is_whitespace() {
            ' '
        } else {
            character
        });
    }

    if preview.is_empty() {
        "(empty)".to_string()
    } else {
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_ENDPOINTS, preview};

    #[test]
    fn every_default_endpoint_is_https() {
        assert!(!DEFAULT_ENDPOINTS.is_empty());
        for endpoint in DEFAULT_ENDPOINTS {
            assert!(
                endpoint.starts_with("https://"),
                "\"{endpoint}\" is not HTTPS"
            );
        }
    }

    #[test]
    fn a_long_answer_is_clipped_to_one_line() {
        let clipped = preview(&format!("<html>\n{}", "x".repeat(100)));
        assert!(clipped.starts_with("<html> x"), "{clipped}");
        assert!(clipped.ends_with("..."), "{clipped}");
        assert!(clipped.chars().count() <= 51, "{clipped}");
    }

    #[test]
    fn an_empty_answer_says_so() {
        assert_eq!(preview(""), "(empty)");
    }

    #[test]
    fn a_multiline_answer_is_put_on_one_line() {
        assert_eq!(preview("a\nb\tc"), "a b c");
    }
}
