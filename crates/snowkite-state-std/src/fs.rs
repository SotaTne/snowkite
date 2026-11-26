//! File-backed [`StateProvider`] using `std::fs` with atomic JSON writes and
//! dirty tracking so unchanged or session-only updates perform zero disk I/O.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use snowkite_state::{
    Cookie, CookieStore, SameSite, StateError, StateProvider, StateResult, StorageKind, WebStorage,
};

use crate::MemoryStateProvider;

#[derive(Debug, Default, Serialize, Deserialize)]
struct DiskState {
    version: u32,
    cookies: Vec<DiskCookie>,
    local_storage: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum DiskSameSite {
    Strict,
    Lax,
    None,
}

impl From<SameSite> for DiskSameSite {
    fn from(s: SameSite) -> Self {
        match s {
            SameSite::Strict => Self::Strict,
            SameSite::Lax => Self::Lax,
            SameSite::None => Self::None,
        }
    }
}

impl From<DiskSameSite> for SameSite {
    fn from(s: DiskSameSite) -> Self {
        match s {
            DiskSameSite::Strict => Self::Strict,
            DiskSameSite::Lax => Self::Lax,
            DiskSameSite::None => Self::None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct DiskCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    secure: bool,
    http_only: bool,
    #[serde(default = "default_true")]
    host_only: bool,
    #[serde(default)]
    same_site: Option<DiskSameSite>,
    #[serde(default)]
    expires_at_ms: Option<i64>,
}

fn default_true() -> bool {
    true
}

impl From<&Cookie> for DiskCookie {
    fn from(c: &Cookie) -> Self {
        Self {
            name: c.name.clone(),
            value: c.value.clone(),
            domain: c.domain.clone(),
            path: c.path.clone(),
            secure: c.secure,
            http_only: c.http_only,
            host_only: c.host_only,
            same_site: c.same_site.map(DiskSameSite::from),
            expires_at_ms: c.expires_at_ms,
        }
    }
}

impl From<DiskCookie> for Cookie {
    fn from(c: DiskCookie) -> Self {
        Self {
            name: c.name,
            value: c.value,
            domain: c.domain,
            path: c.path,
            secure: c.secure,
            http_only: c.http_only,
            host_only: c.host_only,
            same_site: c.same_site.map(SameSite::from),
            expires_at_ms: c.expires_at_ms,
        }
    }
}

/// Local JSON-file-backed [`StateProvider`].
///
/// Cookies and `StorageKind::Local` (`localStorage`) are loaded on [`Self::open`]
/// and atomically written on [`StateProvider::flush`] only when mutated.
/// `StorageKind::Session` (`sessionStorage`) remains ephemeral in memory and
/// never triggers disk writes.
#[derive(Debug)]
pub struct FsStateProvider {
    path: PathBuf,
    inner: MemoryStateProvider,
    dirty: bool,
}

impl FsStateProvider {
    /// Open an existing state file or initialize an empty provider targeting `path`.
    pub fn open(path: impl AsRef<Path>) -> StateResult<Self> {
        let path = path.as_ref().to_path_buf();
        let mut inner = MemoryStateProvider::new();

        if path.exists() {
            let raw = fs::read_to_string(&path)
                .map_err(|e| StateError::Io(format!("read {}: {e}", path.display())))?;
            let disk: DiskState = serde_json::from_str(&raw)
                .map_err(|e| StateError::Serialization(format!("parse {}: {e}", path.display())))?;
            for c in disk.cookies {
                inner.insert_cookie(Cookie::from(c));
            }
            inner.local_storage = disk.local_storage;
        }

        Ok(Self {
            path,
            inner,
            dirty: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
}

impl CookieStore for FsStateProvider {
    fn get_all_cookies(&self) -> StateResult<Vec<Cookie>> {
        self.inner.get_all_cookies()
    }

    fn set_cookie(&mut self, cookie: Cookie) -> StateResult<()> {
        self.inner.set_cookie(cookie)?;
        self.dirty = true;
        Ok(())
    }

    fn remove_cookie(
        &mut self,
        name: &str,
        domain: Option<&str>,
        path: Option<&str>,
    ) -> StateResult<usize> {
        let removed = self.inner.remove_cookie(name, domain, path)?;
        if removed > 0 {
            self.dirty = true;
        }
        Ok(removed)
    }

    fn clear_cookies(&mut self) -> StateResult<()> {
        if !self.inner.cookies.is_empty() {
            self.inner.clear_cookies()?;
            self.dirty = true;
        }
        Ok(())
    }
}

impl WebStorage for FsStateProvider {
    fn get_item(&self, kind: StorageKind, origin: &str, key: &str) -> StateResult<Option<String>> {
        self.inner.get_item(kind, origin, key)
    }

    fn set_item(
        &mut self,
        kind: StorageKind,
        origin: &str,
        key: &str,
        value: &str,
    ) -> StateResult<()> {
        self.inner.set_item(kind, origin, key, value)?;
        if kind == StorageKind::Local {
            self.dirty = true;
        }
        Ok(())
    }

    fn remove_item(&mut self, kind: StorageKind, origin: &str, key: &str) -> StateResult<()> {
        let existed = self.inner.get_item(kind, origin, key)?.is_some();
        self.inner.remove_item(kind, origin, key)?;
        if kind == StorageKind::Local && existed {
            self.dirty = true;
        }
        Ok(())
    }

    fn clear(&mut self, kind: StorageKind, origin: &str) -> StateResult<()> {
        let existed = !self.inner.keys(kind, origin)?.is_empty();
        self.inner.clear(kind, origin)?;
        if kind == StorageKind::Local && existed {
            self.dirty = true;
        }
        Ok(())
    }

    fn keys(&self, kind: StorageKind, origin: &str) -> StateResult<Vec<String>> {
        self.inner.keys(kind, origin)
    }

    fn entries(&self, kind: StorageKind, origin: &str) -> StateResult<Vec<(String, String)>> {
        self.inner.entries(kind, origin)
    }
}

impl StateProvider for FsStateProvider {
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

    fn flush(&mut self) -> StateResult<()> {
        if !self.dirty {
            return Ok(());
        }

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| StateError::Io(format!("mkdir {}: {e}", parent.display())))?;
            }
        }

        let disk = DiskState {
            version: 1,
            cookies: self.inner.iter_cookies().map(DiskCookie::from).collect(),
            local_storage: self.inner.local_storage.clone(),
        };
        let json = serde_json::to_string_pretty(&disk)
            .map_err(|e| StateError::Serialization(e.to_string()))?;

        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json)
            .map_err(|e| StateError::Io(format!("write {}: {e}", tmp.display())))?;
        fs::rename(&tmp, &self.path).map_err(|e| {
            StateError::Io(format!(
                "rename {} -> {}: {e}",
                tmp.display(),
                self.path.display()
            ))
        })?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_provider_persists_cookies_and_local_storage_but_not_session_storage() {
        let dir =
            std::env::temp_dir().join(format!("snowkite-state-fs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let state_file = dir.join("profile/state.json");

        {
            let mut provider = FsStateProvider::open(&state_file).unwrap();
            // Clean flush and session-only writes must not touch disk.
            provider.flush().unwrap();
            assert!(!state_file.exists());

            provider
                .storage_mut()
                .set_item(StorageKind::Session, "https://example.com", "tab", "1")
                .unwrap();
            assert!(!provider.is_dirty());
            provider.flush().unwrap();
            assert!(!state_file.exists());

            let cookie = Cookie {
                name: "token".into(),
                value: "xyz".into(),
                domain: "example.com".into(),
                path: "/".into(),
                secure: true,
                http_only: true,
                host_only: true,
                same_site: Some(SameSite::Strict),
                expires_at_ms: Some(1_900_000_000_000),
            };
            provider.cookies_mut().set_cookie(cookie).unwrap();
            provider
                .storage_mut()
                .set_item(StorageKind::Local, "https://example.com", "theme", "dark")
                .unwrap();
            assert!(provider.is_dirty());
            provider.flush().unwrap();
            assert!(!provider.is_dirty());
            assert!(state_file.exists());
        }

        // Reopen from disk in a fresh provider instance.
        let reloaded = FsStateProvider::open(&state_file).unwrap();
        let cookies = reloaded.cookies().get_all_cookies().unwrap();
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "token");
        assert_eq!(cookies[0].value, "xyz");
        assert_eq!(cookies[0].same_site, Some(SameSite::Strict));
        assert_eq!(
            reloaded
                .storage()
                .get_item(StorageKind::Local, "https://example.com", "theme")
                .unwrap()
                .as_deref(),
            Some("dark")
        );
        // sessionStorage must not persist across sessions.
        assert_eq!(
            reloaded
                .storage()
                .get_item(StorageKind::Session, "https://example.com", "tab")
                .unwrap(),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
