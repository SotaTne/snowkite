//! Single loaded browser page combining its URL, DOM, and V8 `JsRuntime`.

use snowkite_v8::{DomHandle, DomShimOptions, JsRuntime};
use url::Url;

use crate::error::RuntimeResult;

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
        let dom = DomHandle::new(html, url.as_str());
        let opts = DomShimOptions {
            page_url: url.to_string(),
            initial_cookie_string: initial_cookie_string.to_string(),
        };
        let runtime = JsRuntime::with_dom_shim_options(dom, dom_shim_snapshot, &opts)?;
        let mut page = Self { url, runtime };
        page.run_inline_scripts()?;
        Ok(page)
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
            .query_selector_all_native("script")
            .unwrap_or_default();

        let mut sources = Vec::new();
        for id in script_ids {
            if id < 0 {
                continue;
            }
            let uid = id as u32;
            let outer = self.runtime.dom().outer_html(uid);
            let open_tag = outer.split('>').next().unwrap_or("");
            if has_src_attr(open_tag) {
                continue;
            }
            let code = self.runtime.dom().text_content(uid);
            if !code.trim().is_empty() {
                sources.push(code);
            }
        }

        for code in sources {
            self.runtime.eval_to_string(&code)?;
        }
        Ok(())
    }
}

fn has_src_attr(open_tag: &str) -> bool {
    let lower = open_tag.to_ascii_lowercase();
    lower.contains(" src=") || lower.contains("\tsrc=") || lower.contains("\nsrc=")
}
