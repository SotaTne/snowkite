//! Pluggable single-hop HTTP transport trait and plain request/response types.

use std::fmt;
use std::future::Future;

use url::Url;

/// Error returned by an [`HttpTransport`] implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    message: String,
}

impl HttpError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpError {}

impl From<String> for HttpError {
    fn from(message: String) -> Self {
        Self { message }
    }
}

impl From<&str> for HttpError {
    fn from(message: &str) -> Self {
        Self {
            message: message.to_owned(),
        }
    }
}

/// Single-hop outbound HTTP request passed to [`HttpTransport::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Authoritative `Cookie` header computed from `snowkite-state::CookieStore`.
    pub cookie_header: Option<String>,
}

impl HttpRequest {
    /// Construct a plain `GET` request with an optional `Cookie` header.
    pub fn get(url: Url, cookie_header: Option<String>) -> Self {
        Self {
            url,
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            cookie_header,
        }
    }
}

/// Single-hop HTTP response returned by [`HttpTransport::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    /// Response headers exposed to JS (implementations MUST omit `Set-Cookie`).
    pub headers: Vec<(String, String)>,
    /// Raw `Set-Cookie` header values for `snowkite-runtime` to apply to `CookieStore`.
    pub set_cookies: Vec<String>,
    /// Raw `Location` header value if present.
    pub location: Option<String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Returns `true` for 2xx HTTP status codes.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Returns `true` for HTTP redirect status codes (`301/302/303/307/308`).
    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }

    /// Decode `body` as UTF-8 (lossy).
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Pluggable single-hop HTTP transport.
///
/// Implementations MUST NOT follow redirects automatically; `snowkite-runtime`
/// handles redirects, cookie policy, and method rewriting uniformly across
/// navigation, `<script src>`, and JS `fetch()`.
pub trait HttpTransport {
    type Future<'a>: Future<Output = Result<HttpResponse, HttpError>> + 'a
    where
        Self: 'a;

    /// Send a single HTTP request and return the raw single-hop response.
    fn send(&self, request: HttpRequest) -> Self::Future<'_>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_status_helpers_classify_success_and_redirects() {
        let resp = |status| HttpResponse {
            status,
            status_text: String::new(),
            headers: vec![],
            set_cookies: vec![],
            location: None,
            body: b"ok".to_vec(),
        };

        assert!(resp(200).is_success());
        assert!(resp(204).is_success());
        assert!(!resp(302).is_success());
        assert!(!resp(404).is_success());

        for code in [301, 302, 303, 307, 308] {
            assert!(resp(code).is_redirect(), "expected {code} to be redirect");
        }
        assert!(!resp(200).is_redirect());
        assert!(!resp(304).is_redirect());
        assert_eq!(resp(200).text_lossy(), "ok");
    }
}
