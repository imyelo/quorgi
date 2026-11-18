//! The HTTP seam adapters depend on.
//!
//! An adapter builds a request and reads a response; it never creates a socket. The
//! production implementation is `reqwest` blocking with rustls, and a test can pass
//! any replaying implementation instead. Keeping the seam this small is what lets
//! the adapter be tested without network access.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

/// One request, fully built by an adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// A request body, already encoded. `None` is a bodyless request, which is every
    /// GET this build sends and a POST a provider asked for without one.
    pub body: Option<Vec<u8>>,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            method: HttpMethod::Post,
            url: url.into(),
            headers: Vec::new(),
            body: Some(body.into()),
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// The part of a response an adapter actually reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

/// A request that never produced a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    Timeout,
    Transport(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => formatter.write_str("request timed out"),
            Self::Transport(detail) => write!(formatter, "network error: {detail}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// What an adapter talks to. Implementations must not retry: one call is one request.
pub trait HttpClient {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError>;
}

/// The `User-Agent` quorgi sends. One build reports one client, whatever the provider.
pub(crate) const USER_AGENT: &str = concat!("quorgi/", env!("CARGO_PKG_VERSION"));

/// The production client: synchronous `reqwest` over rustls, no runtime of ours.
pub struct ReqwestClient {
    client: reqwest::blocking::Client,
}

/// The client-wide timeout every adapter request gets.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

impl ReqwestClient {
    pub fn new() -> Result<Self, HttpError> {
        Self::with_timeout(DEFAULT_TIMEOUT)
    }

    /// The same client with a shorter or longer client-wide timeout.
    ///
    /// The default stays 20 s, as [`ReqwestClient::new`] builds it; a caller whose
    /// request is deliberately cheaper than an adapter's — the public-IP echo gets
    /// [`crate::pubip::TIMEOUT`] — builds its own client here instead of inheriting
    /// the adapter budget.
    pub fn with_timeout(timeout: Duration) -> Result<Self, HttpError> {
        reqwest::blocking::Client::builder()
            .timeout(timeout)
            .build()
            .map(|client| Self { client })
            .map_err(|error| HttpError::Transport(error.to_string()))
    }
}

impl HttpClient for ReqwestClient {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        let method = match request.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
        };

        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }

        let response = builder.send().map_err(|error| {
            if error.is_timeout() {
                HttpError::Timeout
            } else {
                HttpError::Transport(error.to_string())
            }
        })?;

        let status = response.status().as_u16();
        let body = response
            .bytes()
            .map_err(|error| HttpError::Transport(error.to_string()))?
            .to_vec();

        Ok(HttpResponse { status, body })
    }
}
