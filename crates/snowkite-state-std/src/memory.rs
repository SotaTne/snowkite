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
    fn get_all_cookies(&self) -> StateResult<Vec<Cookie>> {
        Ok(self.cookies.clone())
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

    fn remove_cookie(
        &mut self,
        name: &str,
        domain: Option<&str>,
        path: Option<&str>,
    ) -> StateResult<usize> {
        let before = self.cookies.len();
        self.cookies.retain(|c| {
            let name_match = c.name == name;
            let domain_match = domain.is_none_or(|d| c.domain.eq_ignore_ascii_case(d));
            let path_match = path.is_none_or(|p| c.path == p);
            !(name_match && domain_match && path_match)
        });
        Ok(before - self.cookies.len())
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
            .set_cookie(sample_cookie("sid", "v2", "example.com", "/"))
            .unwrap();
        provider
            .cookies_mut()
            .set_cookie(sample_cookie("other", "ok", "example.com", "/app"))
            .unwrap();

        let all = provider.cookies().get_all_cookies().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].value, "v2");

        assert_eq!(
            provider
                .cookies_mut()
                .remove_cookie("other", Some("example.com"), None)
                .unwrap(),
            1
        );
        assert_eq!(provider.cookies().get_all_cookies().unwrap().len(), 1);

        provider.cookies_mut().clear_cookies().unwrap();
        assert!(provider.cookies().get_all_cookies().unwrap().is_empty());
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
    }
}
