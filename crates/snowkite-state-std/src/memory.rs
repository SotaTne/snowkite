//! Ephemeral in-memory [`StateProvider`] for stateless sessions and e2e tests.

use std::collections::BTreeMap;

use snowkite_state::{Cookie, CookieStore, StateProvider, StateResult, StorageKind, WebStorage};

/// In-memory browser state provider (cookies + `localStorage` + `sessionStorage`).
#[derive(Debug, Default, Clone)]
pub struct MemoryStateProvider {
    pub(crate) cookies: Vec<Cookie>,
    pub(crate) local_storage: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) session_storage: BTreeMap<String, BTreeMap<String, String>>,
}

impl MemoryStateProvider {
    pub fn new() -> Self {
        Self::default()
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
    fn get_cookies(&self, domain: &str, path: &str, is_https: bool) -> StateResult<Vec<Cookie>> {
        Ok(self
            .cookies
            .iter()
            .filter(|c| c.matches(domain, path, is_https))
            .cloned()
            .collect())
    }

    fn set_cookie(&mut self, cookie: Cookie) -> StateResult<()> {
        if let Some(existing) = self
            .cookies
            .iter_mut()
            .find(|c| c.domain == cookie.domain && c.path == cookie.path && c.name == cookie.name)
        {
            *existing = cookie;
        } else {
            self.cookies.push(cookie);
        }
        Ok(())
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
        if let Some(bucket) = self.storage_map_mut(kind).get_mut(origin) {
            bucket.remove(key);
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

    #[test]
    fn memory_provider_stores_and_replaces_cookies() {
        let mut provider = MemoryStateProvider::new();
        let c1 = Cookie::parse_set_cookie("sid=v1; Path=/", "example.com", "/").unwrap();
        let c2 = Cookie::parse_set_cookie("sid=v2; Path=/", "example.com", "/").unwrap();

        provider.cookies_mut().set_cookie(c1).unwrap();
        provider.cookies_mut().set_cookie(c2).unwrap();

        let header = provider
            .cookies()
            .cookie_header("example.com", "/", true, true)
            .unwrap();
        assert_eq!(header, "sid=v2");

        provider.cookies_mut().clear_cookies().unwrap();
        assert!(provider
            .cookies()
            .get_cookies("example.com", "/", true)
            .unwrap()
            .is_empty());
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
                .get_item(StorageKind::Local, "https://a.example", "k")
                .unwrap()
                .as_deref(),
            Some("local-a")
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
    }
}
