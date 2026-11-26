//! Cookie data model, minimal `Set-Cookie` parsing, and [`CookieStore`] trait.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::StateResult;

/// Cookie `SameSite` attribute policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
    None,
}

/// A single browser cookie stored per domain and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub same_site: Option<SameSite>,
    pub expires_at_ms: Option<i64>,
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
        let mut host_only = true;
        let mut path = if default_path.starts_with('/') {
            default_path.to_string()
        } else {
            "/".to_string()
        };
        let mut secure = false;
        let mut http_only = false;
        let mut same_site = None;
        let mut expires_at_ms = None;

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
                    host_only = false;
                } else if key.eq_ignore_ascii_case("path") && val.starts_with('/') {
                    path = val.to_string();
                } else if key.eq_ignore_ascii_case("samesite") {
                    same_site = if val.eq_ignore_ascii_case("strict") {
                        Some(SameSite::Strict)
                    } else if val.eq_ignore_ascii_case("lax") {
                        Some(SameSite::Lax)
                    } else if val.eq_ignore_ascii_case("none") {
                        Some(SameSite::None)
                    } else {
                        None
                    };
                } else if key.eq_ignore_ascii_case("max-age") {
                    if let Ok(secs) = val.parse::<i64>() {
                        expires_at_ms = Some(if secs <= 0 {
                            0
                        } else {
                            now_unix_ms().saturating_add(secs.saturating_mul(1_000))
                        });
                    }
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
            host_only,
            same_site,
            expires_at_ms,
        })
    }

    /// Return true if this cookie is expired relative to `now_ms`.
    pub fn is_expired(&self, now_ms: i64) -> bool {
        self.expires_at_ms.is_some_and(|exp| exp <= now_ms)
    }

    /// Return true if this cookie should be sent to `(domain, path, is_https)`.
    pub fn matches(&self, domain: &str, path: &str, is_https: bool) -> bool {
        if self.secure && !is_https {
            return false;
        }
        let host = domain.to_ascii_lowercase();
        let domain_ok = if self.host_only {
            host == self.domain
        } else {
            host == self.domain
                || (host.len() > self.domain.len()
                    && host.ends_with(&self.domain)
                    && host.as_bytes()[host.len() - self.domain.len() - 1] == b'.')
        };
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

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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

/// Storage-agnostic cookie store interface aligned with Kitesurf / CDP needs.
pub trait CookieStore {
    /// Return all non-expired cookies matching `(domain, path, is_https)`.
    fn get_cookies(&self, domain: &str, path: &str, is_https: bool) -> StateResult<Vec<Cookie>>;

    /// Return all stored cookies (used by CDP `Network.getAllCookies`).
    fn get_all_cookies(&self) -> StateResult<Vec<Cookie>>;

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
    /// Setting an already-expired cookie (e.g. `Max-Age=0`) removes the matching entry.
    fn set_cookie(&mut self, cookie: Cookie) -> StateResult<()>;

    /// Remove cookies matching `name` and optional `domain` / `path` filters
    /// (used by CDP `Network.deleteCookies`). Returns the count removed.
    fn remove_cookie(
        &mut self,
        name: &str,
        domain: Option<&str>,
        path: Option<&str>,
    ) -> StateResult<usize>;

    /// Remove all stored cookies.
    fn clear_cookies(&mut self) -> StateResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_set_cookie_extracts_attributes() {
        let c = Cookie::parse_set_cookie(
            "sid=abc123; Domain=.Example.COM; Path=/app; Secure; HttpOnly; SameSite=Lax; Max-Age=60",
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
        assert!(!c.host_only);
        assert_eq!(c.same_site, Some(SameSite::Lax));
        assert!(c.expires_at_ms.is_some_and(|t| t > 0));
    }

    #[test]
    fn cookie_matches_respects_host_only_domain_path_and_scheme() {
        let host_only =
            Cookie::parse_set_cookie("a=1; Path=/app; Secure", "example.com", "/").unwrap();
        assert!(host_only.host_only);
        assert!(host_only.matches("example.com", "/app", true));
        assert!(!host_only.matches("sub.example.com", "/app", true));
        assert!(!host_only.matches("example.com", "/app", false));
        assert!(!host_only.matches("example.com", "/application", true));

        let domain_wide =
            Cookie::parse_set_cookie("b=2; Domain=example.com; Path=/app", "app.example.com", "/")
                .unwrap();
        assert!(!domain_wide.host_only);
        assert!(domain_wide.matches("example.com", "/app", true));
        assert!(domain_wide.matches("sub.example.com", "/app/page", true));
        assert!(!domain_wide.matches("badexample.com", "/app", true));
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
