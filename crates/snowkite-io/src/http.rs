//! Pluggable single-hop HTTP transport trait and plain request/response types.

use std::fmt;
use std::future::Future;

pub use http::StatusCode;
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
    pub status: StatusCode,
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
        self.status.is_success()
    }

    /// Returns `true` for HTTP redirect status codes (`301/302/303/307/308`).
    pub fn is_redirect(&self) -> bool {
        matches!(
            self.status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        )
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
            headers: vec![],
            set_cookies: vec![],
            location: None,
            body: b"ok".to_vec(),
        };

        assert!(resp(StatusCode::OK).is_success());
        assert!(resp(StatusCode::NO_CONTENT).is_success());
        assert!(!resp(StatusCode::FOUND).is_success());
        assert!(!resp(StatusCode::NOT_FOUND).is_success());

        for code in [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::SEE_OTHER,
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            assert!(resp(code).is_redirect(), "expected {code} to be redirect");
        }
        assert!(!resp(StatusCode::OK).is_redirect());
        assert!(!resp(StatusCode::NOT_MODIFIED).is_redirect());
        assert_eq!(resp(StatusCode::OK).text_lossy(), "ok");
    }
}
