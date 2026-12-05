//! RFC 6265 cookie policy backed by the `cookie_store` crate over any
//! [`snowkite_state::CookieStore`].

use cookie_store::{
    Cookie as StoreCookie, CookieDomain, CookieError, CookieExpiration,
    CookieStore as RfcCookieStore, RawCookie,
};
use snowkite_state::{Cookie, CookieStore, SameSite, StateResult};
use url::Url;

const NANOS_PER_MILLI: i128 = 1_000_000;
const ROOT_PATH: &str = "/";

/// Apply a `Set-Cookie` header to `store` using `cookie_store`'s RFC 6265 parser
/// and domain/expiry validation. Returns `true` if the header was accepted.
pub fn apply_set_cookie_header(
    store: &mut dyn CookieStore,
    raw: &str,
    request_url: &Url,
) -> StateResult<bool> {
    let mut jar = RfcCookieStore::default();
    match jar.parse(raw, request_url) {
        Ok(_) => {
            if let Some(accepted) = jar.iter_any().next() {
                store.set_cookie(from_store_cookie(accepted))?;
            }
            Ok(true)
        }
        Err(CookieError::Expired) => {
            if let Ok(parsed) = StoreCookie::parse(raw, request_url) {
                let c = from_store_cookie(&parsed);
                store.remove_cookie(&c.name, Some(&c.domain), Some(&c.path))?;
            }
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

/// Apply a `document.cookie = "..."` write from page script to `store`.
/// Per RFC 6265 §5.3 (and Kitesurf's `setFromDocumentCookie`), scripts cannot
/// set `HttpOnly` cookies or overwrite/expire an existing `HttpOnly` cookie.
pub fn apply_document_cookie_write(
    store: &mut dyn CookieStore,
    raw: &str,
    page_url: &Url,
) -> StateResult<bool> {
    let Ok(parsed) = StoreCookie::parse(raw, page_url) else {
        return Ok(false);
    };
    if parsed.http_only().unwrap_or(false) {
        return Ok(false);
    }
    let candidate = from_store_cookie(&parsed);
    let existing_http_only = store.get_all_cookies()?.into_iter().any(|c| {
        c.http_only
            && c.name == candidate.name
            && c.domain == candidate.domain
            && c.path == candidate.path
    });
    if existing_http_only {
        return Ok(false);
    }
    apply_set_cookie_header(store, raw, page_url)
}

/// Build the HTTP `Cookie` request header for `url` (includes `HttpOnly` cookies).
pub fn cookie_header_for_url(store: &dyn CookieStore, url: &Url) -> StateResult<Option<String>> {
    let formatted = format_matching(store, url, true)?;
    Ok((!formatted.is_empty()).then_some(formatted))
}

/// Build the script-visible `document.cookie` string for `url` (omits `HttpOnly`).
pub fn document_cookie_string(store: &dyn CookieStore, url: &Url) -> StateResult<String> {
    format_matching(store, url, false)
}

fn format_matching(
    store: &dyn CookieStore,
    url: &Url,
    include_http_only: bool,
) -> StateResult<String> {
    let jar = jar_from_store(store)?;
    let mut matched: Vec<_> = jar
        .matches(url)
        .into_iter()
        .filter(|c| include_http_only || !c.http_only().unwrap_or(false))
        .collect();
    // RFC 6265 §5.4: longer paths first, with deterministic name tie-breaker.
    matched.sort_by(|a, b| {
        b.path
            .len()
            .cmp(&a.path.len())
            .then_with(|| a.name().cmp(b.name()))
    });
    Ok(matched
        .into_iter()
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; "))
}

fn jar_from_store(store: &dyn CookieStore) -> StateResult<RfcCookieStore> {
    let mut jar = RfcCookieStore::default();
    for c in store.get_all_cookies()? {
        if let Some((sc, origin)) = to_store_cookie(&c) {
            let _ = jar.insert(sc, &origin);
        }
    }
    Ok(jar)
}

fn from_store_cookie(c: &StoreCookie<'_>) -> Cookie {
    let (domain, host_only) = match &c.domain {
        CookieDomain::HostOnly(h) => (h.to_ascii_lowercase(), true),
        CookieDomain::Suffix(s) => (s.to_ascii_lowercase(), false),
        CookieDomain::NotPresent | CookieDomain::Empty => (String::new(), true),
    };
    let same_site = c.same_site().map(|s| match s {
        cookie::SameSite::Strict => SameSite::Strict,
        cookie::SameSite::Lax => SameSite::Lax,
        cookie::SameSite::None => SameSite::None,
    });
    let expires_at_ms = match c.expires {
        CookieExpiration::AtUtc(dt) => Some((dt.unix_timestamp_nanos() / NANOS_PER_MILLI) as i64),
        CookieExpiration::SessionEnd => None,
    };
    Cookie {
        name: c.name().to_string(),
        value: c.value().to_string(),
        domain,
        path: c.path.to_string(),
        secure: c.secure().unwrap_or(false),
        http_only: c.http_only().unwrap_or(false),
        host_only,
        same_site,
        expires_at_ms,
    }
}

fn to_store_cookie(c: &Cookie) -> Option<(StoreCookie<'static>, Url)> {
    let origin = synthetic_url(c)?;
    let mut raw = RawCookie::build((c.name.clone(), c.value.clone()))
        .path(c.path.clone())
        .secure(c.secure)
        .http_only(c.http_only);
    if !c.host_only {
        raw = raw.domain(c.domain.clone());
    }
    if let Some(ss) = c.same_site {
        raw = raw.same_site(match ss {
            SameSite::Strict => cookie::SameSite::Strict,
            SameSite::Lax => cookie::SameSite::Lax,
            SameSite::None => cookie::SameSite::None,
        });
    }
    if let Some(ms) = c.expires_at_ms {
        let nanos = i128::from(ms) * NANOS_PER_MILLI;
        if let Ok(dt) = cookie::time::OffsetDateTime::from_unix_timestamp_nanos(nanos) {
            raw = raw.expires(dt);
        }
    }
    let sc = StoreCookie::try_from_raw_cookie(&raw.build(), &origin).ok()?;
    Some((sc, origin))
}

/// Reconstruct a synthetic origin URL for feeding a stored [`Cookie`] back into
/// `cookie_store`. Returns `None` for malformed entries (fail-closed, never falls
/// back to `localhost`).
fn synthetic_url(c: &Cookie) -> Option<Url> {
    if c.domain.is_empty() {
        return None;
    }
    let scheme = if c.secure { "https" } else { "http" };
    let path = if c.path.starts_with(ROOT_PATH) {
        c.path.as_str()
    } else {
        ROOT_PATH
    };
    Url::parse(&format!("{scheme}://{}{path}", c.domain)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use snowkite_state::StateProvider;
    use snowkite_state_std::MemoryStateProvider;

    #[test]
    fn host_only_domain_and_expiry_delegated_to_cookie_store() {
        let mut state = MemoryStateProvider::new();
        let origin = Url::parse("https://app.example.com/dir/page").unwrap();

        assert!(
            apply_set_cookie_header(state.cookies_mut(), "host=1; Secure; HttpOnly", &origin)
                .unwrap()
        );
        assert!(apply_set_cookie_header(
            state.cookies_mut(),
            "wide=2; Domain=example.com; Path=/; SameSite=Lax",
            &origin
        )
        .unwrap());
        // Cross-domain Set-Cookie must be rejected.
        assert!(
            !apply_set_cookie_header(state.cookies_mut(), "evil=3; Domain=other.com", &origin)
                .unwrap()
        );

        assert_eq!(
            cookie_header_for_url(state.cookies(), &origin)
                .unwrap()
                .as_deref(),
            Some("host=1; wide=2")
        );
        assert_eq!(
            document_cookie_string(state.cookies(), &origin).unwrap(),
            "wide=2"
        );

        let sub = Url::parse("https://sub.example.com/").unwrap();
        assert_eq!(
            cookie_header_for_url(state.cookies(), &sub)
                .unwrap()
                .as_deref(),
            Some("wide=2")
        );

        // Max-Age=0 deletes `wide`.
        apply_set_cookie_header(
            state.cookies_mut(),
            "wide=; Domain=example.com; Path=/; Max-Age=0",
            &origin,
        )
        .unwrap();
        assert_eq!(cookie_header_for_url(state.cookies(), &sub).unwrap(), None);
    }

    #[test]
    fn document_cookie_write_cannot_create_or_overwrite_http_only() {
        let mut state = MemoryStateProvider::new();
        let origin = Url::parse("https://a.test/app").unwrap();

        assert!(apply_set_cookie_header(
            state.cookies_mut(),
            "sid=secret; Path=/; HttpOnly",
            &origin
        )
        .unwrap());

        // Script cannot set HttpOnly or overwrite existing HttpOnly cookie.
        assert!(
            !apply_document_cookie_write(state.cookies_mut(), "sid=hacked; Path=/", &origin)
                .unwrap()
        );
        assert!(!apply_document_cookie_write(
            state.cookies_mut(),
            "bad=1; Path=/; HttpOnly",
            &origin
        )
        .unwrap());
        // Normal script cookie write succeeds.
        assert!(
            apply_document_cookie_write(state.cookies_mut(), "pref=dark; Path=/", &origin).unwrap()
        );

        assert_eq!(
            cookie_header_for_url(state.cookies(), &origin)
                .unwrap()
                .as_deref(),
            Some("pref=dark; sid=secret")
        );
        assert_eq!(
            document_cookie_string(state.cookies(), &origin).unwrap(),
            "pref=dark"
        );
    }
}
