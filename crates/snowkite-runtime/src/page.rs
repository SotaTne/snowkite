//! Single loaded browser page combining its URL, DOM, and V8 `JsRuntime`.

use snowkite_state::{StateProvider, StorageKind};
use snowkite_v8::{DomHandle, DomShimOptions, JsRuntime, JsStorageArea, JsStorageOp};
use url::Url;

use crate::cookies::{apply_document_cookie_write, document_cookie_string};
use crate::error::RuntimeResult;

/// Inline classic `<script>` elements: excludes external `<script src="...">`
/// and non-JavaScript data blocks (e.g. `type="application/json"`, `type="module"`).
const INLINE_CLASSIC_SCRIPT_SELECTOR: &str = concat!(
    "script:not([src]):not([type]), ",
    "script:not([src])[type=\"\"], ",
    "script:not([src])[type=\"text/javascript\" i], ",
    "script:not([src])[type=\"application/javascript\" i]",
);

/// A live browser page navigated by [`crate::Browser`].
pub struct Page {
    url: Url,
    runtime: JsRuntime,
}

impl Page {
    /// Materialize a page from fetched HTML, boot `dom-shim` from `dom_shim_snapshot`,
    /// and execute inline classic `<script>` elements in document order.
    pub fn load(
        url: Url,
        html: &str,
        initial_cookie_string: &str,
        dom_shim_snapshot: Vec<u8>,
    ) -> RuntimeResult<Self> {
        let opts = DomShimOptions {
            page_url: url.to_string(),
            initial_cookie_string: initial_cookie_string.to_string(),
            ..DomShimOptions::default()
        };
        Self::load_with_options(url, html, &opts, dom_shim_snapshot)
    }

    /// Materialize a page seeded with cookies and Web Storage from `state`.
    pub fn load_with_state<S: StateProvider>(
        url: Url,
        html: &str,
        state: &S,
        dom_shim_snapshot: Vec<u8>,
    ) -> RuntimeResult<Self> {
        let origin = url.origin().ascii_serialization();
        let initial_cookie_string = document_cookie_string(state.cookies(), &url)?;
        let initial_local_storage = state.storage().entries(StorageKind::Local, &origin)?;
        let initial_session_storage = state.storage().entries(StorageKind::Session, &origin)?;
        let opts = DomShimOptions {
            page_url: url.to_string(),
            initial_cookie_string,
            initial_local_storage,
            initial_session_storage,
        };
        Self::load_with_options(url, html, &opts, dom_shim_snapshot)
    }

    fn load_with_options(
        url: Url,
        html: &str,
        opts: &DomShimOptions,
        dom_shim_snapshot: Vec<u8>,
    ) -> RuntimeResult<Self> {
        let dom = DomHandle::new(html, url.as_str());
        let runtime = JsRuntime::with_dom_shim_options(dom, dom_shim_snapshot, opts)?;
        let mut page = Self { url, runtime };
        page.run_inline_scripts()?;
        Ok(page)
    }

    /// Flush queued JS `document.cookie`, `localStorage`, and `sessionStorage`
    /// mutations back into `state` and refresh the script-visible `document.cookie`.
    pub fn sync_state<S: StateProvider>(&mut self, state: &mut S) -> RuntimeResult<()> {
        let cookie_writes = self.runtime.drain_cookie_writes()?;
        if !cookie_writes.is_empty() {
            for raw in cookie_writes {
                apply_document_cookie_write(state.cookies_mut(), &raw, &self.url)?;
            }
            let updated = document_cookie_string(state.cookies(), &self.url)?;
            self.runtime.set_cookie_string(&updated)?;
        }

        let origin = self.url.origin().ascii_serialization();
        for op in self.runtime.drain_storage_ops()? {
            match op {
                JsStorageOp::Set { area, key, value } => {
                    state
                        .storage_mut()
                        .set_item(to_storage_kind(area), &origin, &key, &value)?;
                }
                JsStorageOp::Remove { area, key } => {
                    state
                        .storage_mut()
                        .remove_item(to_storage_kind(area), &origin, &key)?;
                }
                JsStorageOp::Clear { area } => {
                    state.storage_mut().clear(to_storage_kind(area), &origin)?;
                }
            }
        }
        Ok(())
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn title(&self) -> String {
        self.runtime.dom().title()
    }

    pub fn dom(&self) -> &DomHandle {
        self.runtime.dom()
    }

    pub fn eval_to_string(&mut self, source: &str) -> RuntimeResult<String> {
        Ok(self.runtime.eval_to_string(source)?)
    }

    pub fn take_unhandled_rejections(&self) -> Vec<String> {
        self.runtime.take_unhandled_rejections()
    }

    /// Execute all inline classic `<script>` elements currently in the document
    /// in tree order as top-level classic scripts.
    fn run_inline_scripts(&mut self) -> RuntimeResult<()> {
        let script_ids = self
            .runtime
            .dom()
            .query_selector_all_native(INLINE_CLASSIC_SCRIPT_SELECTOR)
            .unwrap_or_default();

        let sources: Vec<String> = script_ids
            .into_iter()
            .filter_map(|id| u32::try_from(id).ok())
            .map(|uid| self.runtime.dom().text_content(uid))
            .filter(|code| !code.trim().is_empty())
            .collect();

        for code in sources {
            self.runtime.eval_to_string(&code)?;
        }
        Ok(())
    }
}

fn to_storage_kind(area: JsStorageArea) -> StorageKind {
    match area {
        JsStorageArea::Local => StorageKind::Local,
        JsStorageArea::Session => StorageKind::Session,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snowkite_state_std::MemoryStateProvider;
    use snowkite_v8::create_js_snapshot;

    fn test_snapshot() -> Vec<u8> {
        let bundle_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../js/dom-shim-bundle/dist/dom-shim.bundle.js");
        let bundle_js = std::fs::read_to_string(&bundle_path).unwrap_or_else(|e| {
            panic!(
                "missing dom-shim bundle at {} ({e}); run `pnpm --dir js/dom-shim-bundle run build`",
                bundle_path.display()
            )
        });
        create_js_snapshot(&bundle_js).expect("snapshot should succeed")
    }

    #[test]
    fn page_load_runs_inline_classic_scripts_and_skips_external_or_data_scripts() {
        let html = concat!(
            "<!doctype html><html><head><title>Page Load Test</title></head><body>",
            "<div id=\"out\"></div>",
            "<script>document.getElementById('out').textContent = '1:' + document.cookie;</script>",
            "<script type=\"text/javascript\">document.getElementById('out').textContent += ',2';</script>",
            "<script src=\"/external.js\">throw new Error('must not run external');</script>",
            "<script type=\"application/json\">{\"not\": \"js\"}</script>",
            "<script type=\"module\">throw new Error('must not run module as classic');</script>",
            "</body></html>",
        );

        let mut page = Page::load(
            Url::parse("https://a.test/page").unwrap(),
            html,
            "theme=dark",
            test_snapshot(),
        )
        .unwrap();

        assert_eq!(page.title(), "Page Load Test");
        assert_eq!(
            page.eval_to_string("document.getElementById('out').textContent")
                .unwrap(),
            "1:theme=dark,2"
        );
    }

    #[test]
    fn page_syncs_cookies_and_web_storage_with_state_provider() {
        let mut state = MemoryStateProvider::new();
        let origin = "https://a.test";
        state
            .storage_mut()
            .set_item(StorageKind::Local, origin, "seeded", "yes")
            .unwrap();

        let html = concat!(
            "<!doctype html><html><body><script>",
            "document.cookie = 'tok=xyz; Path=/';",
            "localStorage.setItem('user', 'alice');",
            "sessionStorage.setItem('step', '1');",
            "</script></body></html>",
        );
        let mut page = Page::load_with_state(
            Url::parse("https://a.test/app").unwrap(),
            html,
            &state,
            test_snapshot(),
        )
        .unwrap();

        assert_eq!(
            page.eval_to_string("localStorage.getItem('seeded') + '|' + localStorage.user")
                .unwrap(),
            "yes|alice"
        );

        page.sync_state(&mut state).unwrap();

        assert_eq!(
            state
                .storage()
                .get_item(StorageKind::Local, origin, "user")
                .unwrap()
                .as_deref(),
            Some("alice")
        );
        assert_eq!(
            state
                .storage()
                .get_item(StorageKind::Session, origin, "step")
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            document_cookie_string(state.cookies(), page.url()).unwrap(),
            "tok=xyz"
        );
    }
}
