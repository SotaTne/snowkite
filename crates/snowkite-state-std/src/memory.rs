//! Ephemeral in-memory [`StateProvider`] for stateless sessions and e2e tests.
//!
//! Uses Rust's cache-friendly `BTreeMap` indexed by normalized domain (mirroring
//! Chromium `net::CookieMonster`'s domain-keyed tree) so lookups, overwrites,
//! and domain-scoped removals avoid O(N) scans and remain deterministic without
//! SipHash overhead.

use std::collections::BTreeMap;

use snowkite_state::{Cookie, CookieStore, StateProvider, StateResult, StorageKind, WebStorage};

type DomainCookies = BTreeMap<(String, String), Cookie>;

/// In-memory browser state provider (cookies + `localStorage` + `sessionStorage`).
#[derive(Debug, Default, Clone)]
pub struct MemoryStateProvider {
    /// Indexed by `domain (lowercase)` -> `(path, name)` -> `Cookie`.
    pub(crate) cookies: BTreeMap<String, DomainCookies>,
    pub(crate) local_storage: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) session_storage: BTreeMap<String, BTreeMap<String, String>>,
}

impl MemoryStateProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn insert_cookie(&mut self, cookie: Cookie) {
        let domain_key = cookie.domain.to_ascii_lowercase();
        let entry_key = (cookie.path.clone(), cookie.name.clone());
        self.cookies
            .entry(domain_key)
            .or_default()
            .insert(entry_key, cookie);
    }

    pub(crate) fn iter_cookies(&self) -> impl Iterator<Item = &Cookie> {
        self.cookies.values().flat_map(|bucket| bucket.values())
    }

    fn storage_map(&self, kind: StorageKind) -> &BTreeMap<String, BTreeMap<String, String>> {
        match kind {
            StorageKind::Local => &self.local_storage,
            StorageKind::Session => &self.session_storage,
        }
    }

    fn storage_map_mut(
        &mut self,
        kind: StorageKind,
    ) -> &mut BTreeMap<String, BTreeMap<String, String>> {
        match kind {
            StorageKind::Local => &mut self.local_storage,
            StorageKind::Session => &mut self.session_storage,
        }
    }
}

impl CookieStore for MemoryStateProvider {
    fn get_all_cookies(&self) -> StateResult<Vec<Cookie>> {
        Ok(self.iter_cookies().cloned().collect())
    }

    fn set_cookie(&mut self, cookie: Cookie) -> StateResult<()> {
        self.insert_cookie(cookie);
        Ok(())
    }

    fn remove_cookie(
        &mut self,
        name: &str,
        domain: Option<&str>,
        path: Option<&str>,
    ) -> StateResult<usize> {
        let mut removed = 0;
        if let Some(domain) = domain {
            let domain_key = domain.to_ascii_lowercase();
            let remove_bucket = if let Some(bucket) = self.cookies.get_mut(&domain_key) {
                if let Some(path) = path {
                    if bucket
                        .remove(&(path.to_string(), name.to_string()))
                        .is_some()
                    {
                        removed += 1;
                    }
                } else {
                    let before = bucket.len();
                    bucket.retain(|(_, n), _| n != name);
                    removed += before - bucket.len();
                }
                bucket.is_empty()
            } else {
                false
            };
            if remove_bucket {
                self.cookies.remove(&domain_key);
            }
            return Ok(removed);
        }

        self.cookies.retain(|_, bucket| {
            let before = bucket.len();
            bucket.retain(|(p, n), _| !(n == name && path.is_none_or(|want| p == want)));
            removed += before - bucket.len();
            !bucket.is_empty()
        });
        Ok(removed)
    }

    fn clear_cookies(&mut self) -> StateResult<()> {
        self.cookies.clear();
        Ok(())
    }
}

impl WebStorage for MemoryStateProvider {
    fn get_item(&self, kind: StorageKind, origin: &str, key: &str) -> StateResult<Option<String>> {
        Ok(self
            .storage_map(kind)
            .get(origin)
            .and_then(|bucket| bucket.get(key))
            .cloned())
    }

    fn set_item(
        &mut self,
        kind: StorageKind,
        origin: &str,
        key: &str,
        value: &str,
    ) -> StateResult<()> {
        self.storage_map_mut(kind)
            .entry(origin.to_string())
            .or_default()
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn remove_item(&mut self, kind: StorageKind, origin: &str, key: &str) -> StateResult<()> {
        let remove_bucket = if let Some(bucket) = self.storage_map_mut(kind).get_mut(origin) {
            bucket.remove(key);
            bucket.is_empty()
        } else {
            false
        };
        if remove_bucket {
            self.storage_map_mut(kind).remove(origin);
        }
        Ok(())
    }

    fn clear(&mut self, kind: StorageKind, origin: &str) -> StateResult<()> {
        self.storage_map_mut(kind).remove(origin);
        Ok(())
    }

    fn keys(&self, kind: StorageKind, origin: &str) -> StateResult<Vec<String>> {
        Ok(self
            .storage_map(kind)
            .get(origin)
            .map(|bucket| bucket.keys().cloned().collect())
            .unwrap_or_default())
    }

    fn entries(&self, kind: StorageKind, origin: &str) -> StateResult<Vec<(String, String)>> {
        Ok(self
            .storage_map(kind)
            .get(origin)
            .map(|bucket| bucket.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default())
    }
}

impl StateProvider for MemoryStateProvider {
    fn cookies(&self) -> &dyn CookieStore {
        self
    }

    fn cookies_mut(&mut self) -> &mut dyn CookieStore {
        self
    }

    fn storage(&self) -> &dyn WebStorage {
        self
    }

    fn storage_mut(&mut self) -> &mut dyn WebStorage {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snowkite_state::SameSite;

    fn sample_cookie(name: &str, value: &str, domain: &str, path: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: path.into(),
            secure: true,
            http_only: false,
            host_only: true,
            same_site: Some(SameSite::Lax),
            expires_at_ms: None,
        }
    }

    #[test]
    fn memory_provider_stores_replaces_and_removes_cookies() {
        let mut provider = MemoryStateProvider::new();
        provider
            .cookies_mut()
            .set_cookie(sample_cookie("sid", "v1", "example.com", "/"))
            .unwrap();
        provider
            .cookies_mut()
            .set_cookie(sample_cookie("sid", "v2", "Example.COM", "/"))
            .unwrap();
        provider
            .cookies_mut()
            .set_cookie(sample_cookie("other", "ok", "example.com", "/app"))
            .unwrap();

        let all = provider.cookies().get_all_cookies().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|c| c.name == "sid" && c.value == "v2"));

        assert_eq!(
            provider
                .cookies_mut()
                .remove_cookie("other", Some("example.com"), Some("/app"))
                .unwrap(),
            1
        );
        assert_eq!(provider.cookies().get_all_cookies().unwrap().len(), 1);

        // Removing the last cookie of a domain cleans up the empty domain bucket.
        assert_eq!(
            provider
                .cookies_mut()
                .remove_cookie("sid", Some("example.com"), None)
                .unwrap(),
            1
        );
        assert!(provider.cookies.is_empty());
    }

    #[test]
    fn memory_provider_isolates_storage_kinds_and_origins() {
        let mut provider = MemoryStateProvider::new();
        provider
            .storage_mut()
            .set_item(StorageKind::Local, "https://a.example", "k", "local-a")
            .unwrap();
        provider
            .storage_mut()
            .set_item(StorageKind::Session, "https://a.example", "k", "session-a")
            .unwrap();
        provider
            .storage_mut()
            .set_item(StorageKind::Local, "https://b.example", "k", "local-b")
            .unwrap();

        assert_eq!(
            provider
                .storage()
                .entries(StorageKind::Local, "https://a.example")
                .unwrap(),
            vec![("k".to_string(), "local-a".to_string())]
        );
        assert_eq!(
            provider
                .storage()
                .get_item(StorageKind::Session, "https://a.example", "k")
                .unwrap()
                .as_deref(),
            Some("session-a")
        );
        assert_eq!(
            provider
                .storage()
                .get_item(StorageKind::Local, "https://b.example", "k")
                .unwrap()
                .as_deref(),
            Some("local-b")
        );

        provider
            .storage_mut()
            .remove_item(StorageKind::Local, "https://a.example", "k")
            .unwrap();
        assert_eq!(
            provider
                .storage()
                .get_item(StorageKind::Local, "https://a.example", "k")
                .unwrap(),
            None
        );
        // Removing the last key of an origin cleans up the empty origin bucket.
        assert!(!provider.local_storage.contains_key("https://a.example"));
    }
}
