//! Cookie data model, minimal `Set-Cookie` parsing, and [`CookieStore`] trait.

use crate::error::StateResult;

/// A single browser cookie stored per domain and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
}

impl Cookie {
    /// Parse a `Set-Cookie` / `document.cookie` assignment string using
    /// `default_domain` and `default_path` when those attributes are omitted.
    pub fn parse_set_cookie(raw: &str, default_domain: &str, default_path: &str) -> Option<Self> {
        let mut parts = raw.split(';');
        let first = parts.next()?.trim();
        let (name, value) = first.split_once('=')?;
        let name = name.trim();
        if name.is_empty() {
            return None;
        }

        let mut domain = default_domain.trim_start_matches('.').to_ascii_lowercase();
        let mut path = if default_path.starts_with('/') {
            default_path.to_string()
        } else {
            "/".to_string()
        };
        let mut secure = false;
        let mut http_only = false;

        for attr in parts {
            let attr = attr.trim();
            if attr.is_empty() {
                continue;
            }
            if let Some((k, v)) = attr.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("domain") && !val.is_empty() {
                    domain = val.trim_start_matches('.').to_ascii_lowercase();
                } else if key.eq_ignore_ascii_case("path") && val.starts_with('/') {
                    path = val.to_string();
                }
            } else if attr.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if attr.eq_ignore_ascii_case("httponly") {
                http_only = true;
            }
        }

        Some(Self {
            name: name.to_string(),
            value: value.trim().to_string(),
            domain,
            path,
            secure,
            http_only,
        })
    }

    /// Return true if this cookie should be sent to `(domain, path, is_https)`.
    pub fn matches(&self, domain: &str, path: &str, is_https: bool) -> bool {
        if self.secure && !is_https {
            return false;
        }
        let host = domain.to_ascii_lowercase();
        let domain_ok = host == self.domain
            || (host.len() > self.domain.len()
                && host.ends_with(&self.domain)
                && host.as_bytes()[host.len() - self.domain.len() - 1] == b'.');
        if !domain_ok {
            return false;
        }
        if self.path == "/" {
            return true;
        }
        path == self.path
            || (path.starts_with(&self.path)
                && (self.path.ends_with('/')
                    || path.as_bytes().get(self.path.len()) == Some(&b'/')))
    }
}

/// Format matching cookies into a `Cookie` header / `document.cookie` string.
pub fn format_cookie_header(cookies: &[Cookie], include_http_only: bool) -> String {
    cookies
        .iter()
        .filter(|c| include_http_only || !c.http_only)
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Storage-agnostic cookie store interface.
pub trait CookieStore {
    /// Return all cookies matching `(domain, path, is_https)`.
    fn get_cookies(&self, domain: &str, path: &str, is_https: bool) -> StateResult<Vec<Cookie>>;

    /// Convenience helper returning the formatted `Cookie` / `document.cookie` string.
    fn cookie_header(
        &self,
        domain: &str,
        path: &str,
        is_https: bool,
        include_http_only: bool,
    ) -> StateResult<String> {
        let cookies = self.get_cookies(domain, path, is_https)?;
        Ok(format_cookie_header(&cookies, include_http_only))
    }

    /// Insert or replace a cookie (keyed by `(domain, path, name)`).
    fn set_cookie(&mut self, cookie: Cookie) -> StateResult<()>;

    /// Remove all stored cookies.
    fn clear_cookies(&mut self) -> StateResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_set_cookie_extracts_attributes() {
        let c = Cookie::parse_set_cookie(
            "sid=abc123; Domain=.Example.COM; Path=/app; Secure; HttpOnly",
            "fallback.example",
            "/",
        )
        .unwrap();
        assert_eq!(c.name, "sid");
        assert_eq!(c.value, "abc123");
        assert_eq!(c.domain, "example.com");
        assert_eq!(c.path, "/app");
        assert!(c.secure);
        assert!(c.http_only);
    }

    #[test]
    fn cookie_matches_domain_path_and_scheme() {
        let c = Cookie::parse_set_cookie("a=1; Path=/app; Secure", "example.com", "/").unwrap();
        assert!(c.matches("example.com", "/app", true));
        assert!(c.matches("sub.example.com", "/app/page", true));
        assert!(!c.matches("example.com", "/app", false));
        assert!(!c.matches("badexample.com", "/app", true));
        assert!(!c.matches("example.com", "/application", true));
    }

    #[test]
    fn format_cookie_header_respects_http_only() {
        let cookies = vec![
            Cookie::parse_set_cookie("pub=1", "example.com", "/").unwrap(),
            Cookie::parse_set_cookie("sec=2; HttpOnly", "example.com", "/").unwrap(),
        ];
        assert_eq!(format_cookie_header(&cookies, false), "pub=1");
        assert_eq!(format_cookie_header(&cookies, true), "pub=1; sec=2");
    }
}
