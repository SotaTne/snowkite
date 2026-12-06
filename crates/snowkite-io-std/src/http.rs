//! `reqwest`-backed [`HttpTransport`] implementation.

use std::future::Future;
use std::pin::Pin;

use reqwest::header::{HeaderName, HeaderValue, COOKIE, LOCATION, SET_COOKIE};
use reqwest::redirect::Policy;
use reqwest::Method;
use snowkite_io::{HttpError, HttpRequest, HttpResponse, HttpTransport};

/// Single-hop HTTP transport backed by [`reqwest::Client`].
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Build a default Snowkite HTTP client (manual redirects, `rustls`, HTTP/2).
    pub fn new() -> Result<Self, HttpError> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent("Snowkite/0.1")
            .build()
            .map_err(|e| HttpError::new(e.to_string()))?;
        Ok(Self { client })
    }

    /// Wrap a caller-configured [`reqwest::Client`].
    ///
    /// Callers should configure `redirect(Policy::none())` so `snowkite-runtime`
    /// can apply per-hop cookie and redirect policies.
    pub fn from_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }
}

impl HttpTransport for ReqwestTransport {
    type Future<'a> = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + Send + 'a>>;

    fn send(&self, req: HttpRequest) -> Self::Future<'_> {
        let client = self.client.clone();
        Box::pin(async move {
            let method = Method::from_bytes(req.method.as_bytes()).map_err(|e| {
                HttpError::new(format!("invalid HTTP method `{}`: {e}", req.method))
            })?;
            let mut builder = client.request(method, req.url);

            for (name, value) in &req.headers {
                // `Cookie` is a Fetch forbidden header; attach only the authoritative jar header.
                if name.eq_ignore_ascii_case("cookie") {
                    continue;
                }
                if let (Ok(hn), Ok(hv)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_str(value),
                ) {
                    builder = builder.header(hn, hv);
                }
            }
            if let Some(cookie_hdr) = req.cookie_header {
                builder = builder.header(COOKIE, cookie_hdr);
            }
            if let Some(body) = req.body {
                builder = builder.body(body);
            }

            let resp = builder
                .send()
                .await
                .map_err(|e| HttpError::new(e.to_string()))?;
            let status = resp.status();
            let location = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let set_cookies = resp
                .headers()
                .get_all(SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok().map(str::to_owned))
                .collect();
            // Per WHATWG Fetch, `Set-Cookie` is a forbidden response-header name and must not
            // be exposed via `Response.headers`.
            let headers = resp
                .headers()
                .iter()
                .filter(|(name, _)| *name != SET_COOKIE)
                .filter_map(|(name, value)| {
                    value
                        .to_str()
                        .ok()
                        .map(|v| (name.as_str().to_string(), v.to_string()))
                })
                .collect();
            let body = resp
                .bytes()
                .await
                .map_err(|e| HttpError::new(e.to_string()))?
                .to_vec();

            Ok(HttpResponse {
                status: status.as_u16(),
                status_text: status.canonical_reason().unwrap_or("").to_string(),
                headers,
                set_cookies,
                location,
                body,
            })
        })
    }
}
