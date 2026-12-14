//! Single loaded browser page combining its URL with a V8 `JsRuntime` that
//! runs on the page's own thread.

use std::time::Duration;

use snowkite_state::{StateProvider, StorageKind};
use snowkite_v8::{
    DomHandle, InitialPageState, JsCallArg, JsRuntime, JsStorageOp, JsValue, PageHooks,
    PageLifecycleEvent,
};
use url::Url;

use crate::console::ConsoleMessage;
use crate::cookies::{apply_document_cookie_write, document_cookie_string};
use crate::error::RuntimeResult;
use crate::execution_thread::ExecutionThread;
use crate::fetch::{FetchRequest, FetchResponse};
use crate::host::{PageHost, PageHostHandle};
use crate::scripts::{scan_classic_scripts, ScriptSource};

const DEFAULT_MAX_TIMER_TASKS: usize = 10_000;

/// A live browser page navigated by [`crate::Browser`].
///
/// The page's isolate lives on a dedicated thread, so any number of pages can
/// be open at once and used or dropped in any order.
pub struct Page {
    url: Url,
    thread: ExecutionThread<PageCore>,
}

/// Page state that lives on the page thread alongside its isolate.
struct PageCore {
    runtime: JsRuntime,
    host: PageHostHandle,
}

impl PageCore {
    fn hooks(&mut self) -> PageHooks<'_> {
        self.runtime
            .hooks()
            .expect("Page boots the DOM shim before construction")
    }
}

impl Page {
    /// Materialize a page from fetched HTML, boot `dom-shim` from the build-time
    /// V8 Startup Snapshot, and execute inline classic `<script>` elements in document order.
    pub fn load(url: Url, html: &str, initial_cookie_string: &str) -> RuntimeResult<Self> {
        let initial_page_state = InitialPageState {
            page_url: url.to_string(),
            initial_cookie_string: initial_cookie_string.to_string(),
            ..InitialPageState::default()
        };
        let mut page = Self::init_with_initial_state(url, html, initial_page_state)?;
        page.run_inline_scripts(html)?;
        Ok(page)
    }

    /// Materialize a page seeded with cookies and Web Storage from `state` and
    /// execute inline classic `<script>` elements in document order.
    pub fn load_with_state<S: StateProvider>(
        url: Url,
        html: &str,
        state: &S,
    ) -> RuntimeResult<Self> {
        let mut page = Self::init_with_state(url, html, state)?;
        page.run_inline_scripts(html)?;
        Ok(page)
    }

    /// Boot `dom-shim` seeded from `state` without executing `<script>` elements yet
    /// (used by [`crate::Browser`] so external `<script src>` and inline scripts run
    /// together in HTML order).
    pub(crate) fn init_with_state<S: StateProvider>(
        url: Url,
        html: &str,
        state: &S,
    ) -> RuntimeResult<Self> {
        let initial_page_state = Self::initial_page_state(&url, state)?;
        Self::init_with_initial_state(url, html, initial_page_state)
    }

    pub(crate) fn init_with_html_bytes<S: StateProvider>(
        url: Url,
        bytes: Vec<u8>,
        content_type: &str,
        state: &S,
    ) -> RuntimeResult<(Self, String)> {
        let initial_page_state = Self::initial_page_state(&url, state)?;
        let content_type = content_type.to_owned();
        let (thread, html) = ExecutionThread::spawn(move || {
            let host = PageHost::new_handle();
            let (runtime, html) = JsRuntime::with_html_bytes(
                bytes,
                &content_type,
                &initial_page_state,
                host.clone(),
            )?;
            Ok((PageCore { runtime, host }, html))
        })?;
        Ok((Self { url, thread }, html))
    }

    fn initial_page_state<S: StateProvider>(
        url: &Url,
        state: &S,
    ) -> RuntimeResult<InitialPageState> {
        let origin = url.origin().ascii_serialization();
        let initial_cookie_string = document_cookie_string(state.cookies(), url)?;
        let initial_local_storage = state.storage().entries(StorageKind::Local, &origin)?;
        let initial_session_storage = state.storage().entries(StorageKind::Session, &origin)?;
        Ok(InitialPageState {
            page_url: url.to_string(),
            initial_cookie_string,
            initial_local_storage,
            initial_session_storage,
        })
    }

    fn init_with_initial_state(
        url: Url,
        html: &str,
        initial_page_state: InitialPageState,
    ) -> RuntimeResult<Self> {
        let html = html.to_owned();
        let base_url = url.to_string();
        let (thread, ()) = ExecutionThread::spawn(move || {
            let dom = DomHandle::new(&html, &base_url);
            let host = PageHost::new_handle();
            let runtime = JsRuntime::with_dom_shim(dom, &initial_page_state, host.clone())?;
            Ok((PageCore { runtime, host }, ()))
        })?;
        Ok(Self { url, thread })
    }

    /// Refresh the script-visible `document.cookie` snapshot from `state`
    /// (e.g. after an external `<script src>` response set new cookies).
    pub(crate) fn refresh_cookie_string<S: StateProvider>(
        &mut self,
        state: &S,
    ) -> RuntimeResult<()> {
        let updated = document_cookie_string(state.cookies(), &self.url)?;
        self.thread
            .call(move |core| core.hooks().set_cookie_string(&updated))?;
        Ok(())
    }

    /// Return the remaining delay until the next scheduled timer, or `None` if idle.
    pub fn next_timer_delay(&self) -> Option<Duration> {
        self.thread
            .call(|core| core.host.borrow().next_timer_delay_ms())
            .map(Duration::from_millis)
    }

    /// Deterministically advance this page's virtual timer clock by `duration`,
    /// firing every due timer in HTML order (flushing microtasks between each
    /// macrotask). Returns the number of timer callbacks executed.
    pub fn advance_timers(&mut self, duration: Duration) -> RuntimeResult<usize> {
        self.advance_timers_with_limit(duration, DEFAULT_MAX_TIMER_TASKS)
    }

    /// Like [`Page::advance_timers`], bounded to at most `max_tasks` callbacks to
    /// guard against runaway intervals or recursive `setTimeout(..., 0)` chains.
    pub fn advance_timers_with_limit(
        &mut self,
        duration: Duration,
        max_tasks: usize,
    ) -> RuntimeResult<usize> {
        let delta_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        self.thread.call(move |core| {
            let timers = core.host.borrow().timers();
            let mut hooks = core.hooks();
            Ok(crate::timers::advance(
                &timers,
                delta_ms,
                max_tasks,
                |due| hooks.invoke_timer(due.id, due.keep_callback),
            )?)
        })
    }

    /// Return `true` if page scripts have queued at least one un-drained `fetch()` request.
    pub(crate) fn has_pending_fetches(&self) -> bool {
        self.thread
            .call(|core| core.host.borrow().has_pending_fetches())
    }

    /// Drain all outbound `fetch()` requests queued by page scripts in FIFO order.
    pub(crate) fn drain_fetch_requests(&self) -> Vec<FetchRequest> {
        self.thread
            .call(|core| core.host.borrow_mut().drain_fetch_requests())
    }

    /// Resolve the page's pending `fetch()` promise `id` with `response`.
    pub(crate) fn resolve_fetch(&mut self, id: u32, response: FetchResponse) -> RuntimeResult<()> {
        self.thread.call(move |core| {
            Ok(core.hooks().resolve_fetch(
                id,
                response.status,
                &response.status_text,
                &response.url,
                &response.headers,
                response.body,
            )?)
        })
    }

    /// Reject the page's pending `fetch()` promise `id` with a `TypeError`.
    pub(crate) fn reject_fetch(&mut self, id: u32, message: &str) -> RuntimeResult<()> {
        let message = message.to_owned();
        self.thread
            .call(move |core| Ok(core.hooks().reject_fetch(id, &message)?))
    }

    /// Drain all `console.*` messages emitted by page scripts in FIFO order.
    pub fn drain_console_messages(&self) -> Vec<ConsoleMessage> {
        self.thread
            .call(|core| core.host.borrow_mut().drain_console_messages())
    }

    /// Drain document lifecycle events recorded by the DOM shim.
    pub fn drain_lifecycle_events(&mut self) -> RuntimeResult<Vec<PageLifecycleEvent>> {
        self.thread
            .call(|core| Ok(core.hooks().drain_lifecycle_events()?))
    }

    /// Flush queued JS `document.cookie`, `localStorage`, and `sessionStorage`
    /// mutations back into `state` and refresh the script-visible `document.cookie`.
    pub fn sync_state<S: StateProvider>(&mut self, state: &mut S) -> RuntimeResult<()> {
        let cookie_writes = self
            .thread
            .call(|core| core.hooks().drain_cookie_writes())?;
        if !cookie_writes.is_empty() {
            for raw in cookie_writes {
                apply_document_cookie_write(state.cookies_mut(), &raw, &self.url)?;
            }
            self.refresh_cookie_string(state)?;
        }

        let origin = self.url.origin().ascii_serialization();
        let storage_ops = self.thread.call(|core| core.hooks().drain_storage_ops())?;
        for op in storage_ops {
            match op {
                JsStorageOp::Set { kind, key, value } => {
                    state.storage_mut().set_item(kind, &origin, &key, &value)?;
                }
                JsStorageOp::Remove { kind, key } => {
                    state.storage_mut().remove_item(kind, &origin, &key)?;
                }
                JsStorageOp::Clear { kind } => {
                    state.storage_mut().clear(kind, &origin)?;
                }
            }
        }
        Ok(())
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn title(&self) -> String {
        self.thread.call(|core| core.runtime.dom().title())
    }

    pub fn eval(&mut self, source: &str) -> RuntimeResult<JsValue> {
        let source = source.to_owned();
        self.thread
            .call(move |core| Ok(core.runtime.eval(&source)?))
    }

    pub fn eval_with_object_id(
        &mut self,
        source: &str,
        retain_object: bool,
    ) -> RuntimeResult<(JsValue, Option<u64>)> {
        let source = source.to_owned();
        self.thread
            .call(move |core| Ok(core.runtime.eval_with_object_id(&source, retain_object)?))
    }

    pub fn call_function_on(
        &mut self,
        function_declaration: &str,
        this_object_id: Option<u64>,
        args: &[JsCallArg],
        await_promise: bool,
        retain_object: bool,
    ) -> RuntimeResult<(JsValue, Option<u64>)> {
        let function_declaration = function_declaration.to_owned();
        let args = args.to_vec();
        self.thread.call(move |core| {
            Ok(core.runtime.call_function_on(
                &function_declaration,
                this_object_id,
                &args,
                await_promise,
                retain_object,
            )?)
        })
    }

    pub fn release_object(&mut self, object_id: u64) {
        self.thread
            .call(move |core| core.runtime.release_object(object_id));
    }

    pub fn eval_to_string(&mut self, source: &str) -> RuntimeResult<String> {
        let source = source.to_owned();
        self.thread
            .call(move |core| Ok(core.runtime.eval_to_string(&source)?))
    }

    pub(crate) fn static_iframe_urls(&self) -> RuntimeResult<Vec<String>> {
        self.thread
            .call(|core| Ok(core.hooks().static_iframe_urls()?))
    }

    pub(crate) fn install_iframe_content(
        &self,
        index: u32,
        url: String,
        content_type: String,
        body: Vec<u8>,
    ) -> RuntimeResult<()> {
        self.thread.call(move |core| {
            Ok(core
                .hooks()
                .install_iframe_content(index, &url, &content_type, body)?)
        })
    }

    pub fn take_unhandled_rejections(&self) -> Vec<String> {
        self.thread
            .call(|core| core.runtime.take_unhandled_rejections())
    }

    /// Execute all inline classic `<script>` elements in `html` in document order.
    fn run_inline_scripts(&mut self, html: &str) -> RuntimeResult<()> {
        let sources: Vec<String> = scan_classic_scripts(html, &self.url)
            .into_iter()
            .filter_map(|script| match script.source {
                ScriptSource::Inline(code) => Some(code),
                ScriptSource::External(_) => None,
            })
            .collect();
        for code in sources {
            self.eval_to_string(&code)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snowkite_state_std::MemoryStateProvider;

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
        let mut page =
            Page::load_with_state(Url::parse("https://a.test/app").unwrap(), html, &state).unwrap();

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

    #[test]
    fn page_advance_timers_runs_nested_timeouts_and_updates_dom() {
        let mut state = MemoryStateProvider::new();
        let html = concat!(
            "<!doctype html><html><body><div id=\"status\">init</div><script>",
            "setTimeout(() => {",
            "  document.getElementById('status').textContent = 'step1';",
            "  setTimeout(() => {",
            "    document.getElementById('status').textContent = 'done';",
            "    localStorage.setItem('hydrated', 'yes');",
            "  }, 20);",
            "}, 10);",
            "</script></body></html>",
        );
        let mut page =
            Page::load_with_state(Url::parse("https://a.test/spa").unwrap(), html, &state).unwrap();

        assert_eq!(page.next_timer_delay(), Some(Duration::from_millis(10)));
        assert_eq!(page.advance_timers(Duration::from_millis(15)).unwrap(), 1);
        assert_eq!(
            page.eval_to_string("document.getElementById('status').textContent")
                .unwrap(),
            "step1"
        );
        assert_eq!(page.next_timer_delay(), Some(Duration::from_millis(15)));

        assert_eq!(page.advance_timers(Duration::from_millis(20)).unwrap(), 1);
        assert_eq!(page.next_timer_delay(), None);
        assert_eq!(
            page.eval_to_string("document.getElementById('status').textContent")
                .unwrap(),
            "done"
        );

        page.sync_state(&mut state).unwrap();
        assert_eq!(
            state
                .storage()
                .get_item(StorageKind::Local, "https://a.test", "hydrated")
                .unwrap()
                .as_deref(),
            Some("yes")
        );
    }

    #[test]
    fn pages_can_be_used_and_dropped_in_any_order() {
        let mut first = Page::load(
            Url::parse("https://a.test/first").unwrap(),
            "<title>first</title>",
            "",
        )
        .unwrap();
        let mut second = Page::load(
            Url::parse("https://a.test/second").unwrap(),
            "<title>second</title>",
            "",
        )
        .unwrap();

        assert_eq!(first.eval_to_string("document.title").unwrap(), "first");
        assert_eq!(second.eval_to_string("document.title").unwrap(), "second");
        drop(first);
        assert_eq!(second.eval_to_string("document.title").unwrap(), "second");
    }

    #[test]
    fn page_thread_panic_reaches_the_caller() {
        let page = Page::load(Url::parse("https://a.test/").unwrap(), "", "").unwrap();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            page.thread
                .call(|_| -> () { panic!("boom on page thread") })
        }));
        let payload = caught.expect_err("panic must reach the caller");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom on page thread"));
    }
}
