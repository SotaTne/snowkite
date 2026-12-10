//! CDP connection state, target/session routing, and domain command dispatch.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::json;
use snowkite_io::{Clock, HttpTransport};
use snowkite_runtime::{run_until_idle, Browser, EventLoopOptions, Page};
use snowkite_state::StateProvider;
use url::Url;

use crate::browser::{self, BrowserMethod};
use crate::emulation::{self, EmulationMethod};
use crate::log::{self, LogMethod};
use crate::network::{self, NetworkMethod};
use crate::page::PageMethod;
use crate::protocol::{
    CdpError, CdpEvent, CdpEventName, CdpOutgoing, CdpRequest, CdpResponse, PARSE_ERROR,
};
use crate::runtime::RuntimeMethod;
use crate::storage::StorageMethod;
use crate::target::TargetMethod;

pub(crate) const ABOUT_BLANK: &str = "about:blank";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CdpMethod {
    Browser(BrowserMethod),
    Emulation(EmulationMethod),
    Log(LogMethod),
    Network(NetworkMethod),
    Storage(StorageMethod),
    Target(TargetMethod),
    Page(PageMethod),
    Runtime(RuntimeMethod),
}

impl CdpMethod {
    fn parse(raw: &str) -> Result<Self, CdpError> {
        let Some((domain, name)) = raw.split_once('.') else {
            return Err(CdpError::method_not_found(raw));
        };
        let parsed = match domain {
            "Browser" => BrowserMethod::parse(name).map(Self::Browser),
            "Emulation" => EmulationMethod::parse(name).map(Self::Emulation),
            "Log" => LogMethod::parse(name).map(Self::Log),
            "Network" => NetworkMethod::parse(name).map(Self::Network),
            "Storage" => StorageMethod::parse(name).map(Self::Storage),
            "Target" => TargetMethod::parse(name).map(Self::Target),
            "Page" => PageMethod::parse(name).map(Self::Page),
            "Runtime" => RuntimeMethod::parse(name).map(Self::Runtime),
            _ => None,
        };
        parsed.ok_or_else(|| CdpError::method_not_found(raw))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TargetInfo<'a> {
    pub(crate) target_id: &'a str,
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) title: String,
    pub(crate) url: &'a str,
    pub(crate) attached: bool,
    pub(crate) can_access_opener: bool,
    pub(crate) browser_context_id: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FrameInfo<'a> {
    pub(crate) id: &'a str,
    pub(crate) loader_id: &'a str,
    pub(crate) url: &'a str,
    pub(crate) security_origin: String,
    pub(crate) mime_type: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExecutionContextAuxData<'a> {
    pub(crate) is_default: bool,
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) frame_id: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExecutionContextDescription<'a> {
    pub(crate) id: u64,
    pub(crate) origin: String,
    pub(crate) name: &'a str,
    pub(crate) unique_id: String,
    pub(crate) aux_data: ExecutionContextAuxData<'a>,
}

pub(crate) struct TargetEntry {
    pub(crate) target_id: String,
    pub(crate) frame_id: String,
    pub(crate) loader_id: String,
    pub(crate) context_id: u64,
    pub(crate) page: Option<Page>,
    pub(crate) page_events_enabled: bool,
    pub(crate) lifecycle_events_enabled: bool,
    pub(crate) runtime_events_enabled: bool,
    /// Named isolated/utility worlds registered via `Page.addScriptToEvaluateOnNewDocument`.
    pub(crate) utility_worlds: Vec<(String, u64)>,
}

impl TargetEntry {
    fn url_str(&self) -> &str {
        self.page
            .as_ref()
            .map(|p| p.url().as_str())
            .unwrap_or(ABOUT_BLANK)
    }

    fn origin_str(&self) -> String {
        self.page
            .as_ref()
            .map(|p| p.url().origin().ascii_serialization())
            .unwrap_or_else(|| "null".to_string())
    }

    fn title_str(&self) -> String {
        self.page.as_ref().map(Page::title).unwrap_or_default()
    }

    pub(crate) fn target_info(&self, attached: bool) -> TargetInfo<'_> {
        TargetInfo {
            target_id: &self.target_id,
            kind: "page",
            title: self.title_str(),
            url: self.url_str(),
            attached,
            can_access_opener: false,
            browser_context_id: "default",
        }
    }

    pub(crate) fn frame_info(&self) -> FrameInfo<'_> {
        FrameInfo {
            id: &self.frame_id,
            loader_id: &self.loader_id,
            url: self.url_str(),
            security_origin: self.origin_str(),
            mime_type: "text/html",
        }
    }

    pub(crate) fn execution_context_info(&self) -> ExecutionContextDescription<'_> {
        ExecutionContextDescription {
            id: self.context_id,
            origin: self.origin_str(),
            name: "",
            unique_id: format!("ctx-{}", self.context_id),
            aux_data: ExecutionContextAuxData {
                is_default: true,
                kind: "default",
                frame_id: &self.frame_id,
            },
        }
    }

    pub(crate) fn world_context_info<'a>(
        &'a self,
        id: u64,
        name: &'a str,
    ) -> ExecutionContextDescription<'a> {
        ExecutionContextDescription {
            id,
            origin: self.origin_str(),
            name,
            unique_id: format!("ctx-{id}"),
            aux_data: ExecutionContextAuxData {
                is_default: false,
                kind: "isolated",
                frame_id: &self.frame_id,
            },
        }
    }
}

/// Runtime-agnostic CDP connection multiplexing targets and flattened `sessionId`
/// channels over a shared [`Browser`] and [`Clock`].
pub struct CdpConnection<S: StateProvider, T: HttpTransport, C: Clock> {
    pub(crate) browser: Browser<S, T>,
    pub(crate) clock: C,
    pub(crate) targets: Vec<TargetEntry>,
    /// `sessionId -> targetId`
    pub(crate) sessions: HashMap<String, String>,
    next_id: u64,
    pub(crate) discover_targets: bool,
    pub(crate) auto_attach: bool,
    pub(crate) event_loop_options: EventLoopOptions,
}

impl<S: StateProvider, T: HttpTransport, C: Clock> CdpConnection<S, T, C> {
    /// Create a new CDP connection backed by `browser` and `clock`.
    pub fn new(browser: Browser<S, T>, clock: C) -> Self {
        Self {
            browser,
            clock,
            targets: Vec::new(),
            sessions: HashMap::new(),
            next_id: 1,
            discover_targets: false,
            auto_attach: false,
            event_loop_options: EventLoopOptions::default(),
        }
    }

    pub fn with_event_loop_options(mut self, options: EventLoopOptions) -> Self {
        self.event_loop_options = options;
        self
    }

    pub fn browser(&self) -> &Browser<S, T> {
        &self.browser
    }

    pub fn browser_mut(&mut self) -> &mut Browser<S, T> {
        &mut self.browser
    }

    /// Parse and handle a raw JSON CDP frame, returning all outgoing events and the response.
    pub async fn handle_raw(&mut self, raw_json: &str) -> Vec<CdpOutgoing> {
        match serde_json::from_str::<CdpRequest>(raw_json) {
            Ok(req) => self.handle_request(req).await,
            Err(err) => vec![CdpOutgoing::Response(CdpResponse::err(
                0,
                None,
                CdpError::new(PARSE_ERROR, format!("invalid CDP JSON: {err}")),
            ))],
        }
    }

    /// Dispatch a parsed [`CdpRequest`] and return all resulting events and the response.
    pub async fn handle_request(&mut self, req: CdpRequest) -> Vec<CdpOutgoing> {
        let mut events = Vec::new();
        let result = match CdpMethod::parse(&req.method) {
            Ok(CdpMethod::Browser(m)) => browser::dispatch(m),
            Ok(CdpMethod::Emulation(m)) => emulation::dispatch(m),
            Ok(CdpMethod::Log(m)) => log::dispatch(m),
            Ok(CdpMethod::Network(m)) => network::dispatch(m),
            Ok(CdpMethod::Storage(m)) => self.dispatch_storage(m, req.params),
            Ok(CdpMethod::Target(m)) => self.dispatch_target(m, req.params, &mut events).await,
            Ok(CdpMethod::Page(m)) => {
                self.dispatch_page(m, req.session_id.as_deref(), req.params, &mut events)
                    .await
            }
            Ok(CdpMethod::Runtime(m)) => {
                self.dispatch_runtime(m, req.session_id.as_deref(), req.params, &mut events)
            }
            Err(err) => Err(err),
        };

        let response = match result {
            Ok(val) => CdpResponse::ok(req.id, req.session_id, val),
            Err(err) => CdpResponse::err(req.id, req.session_id, err),
        };

        let mut out = Vec::with_capacity(events.len() + 1);
        out.extend(events.into_iter().map(CdpOutgoing::Event));
        out.push(CdpOutgoing::Response(response));
        out
    }

    pub(crate) fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub(crate) fn target_attached(&self, target_id: &str) -> bool {
        self.sessions.values().any(|tid| tid == target_id)
    }

    pub(crate) fn resolve_target_idx(&self, session_id: Option<&str>) -> Result<usize, CdpError> {
        let sid =
            session_id.ok_or_else(|| CdpError::server("missing sessionId for page command"))?;
        let target_id = self
            .sessions
            .get(sid)
            .ok_or_else(|| CdpError::server(format!("unknown sessionId `{sid}`")))?;
        self.targets
            .iter()
            .position(|t| &t.target_id == target_id)
            .ok_or_else(|| CdpError::server(format!("target `{target_id}` closed")))
    }

    pub(crate) fn attach_target_internal(
        &mut self,
        target_id: &str,
        events: &mut Vec<CdpEvent>,
    ) -> Result<String, CdpError> {
        let idx = self
            .targets
            .iter()
            .position(|t| t.target_id == target_id)
            .ok_or_else(|| CdpError::server(format!("unknown targetId `{target_id}`")))?;
        let session_id = format!("session-{}", self.alloc_id());
        self.sessions
            .insert(session_id.clone(), target_id.to_string());
        let info = self.targets[idx].target_info(true);
        events.push(CdpEvent::new(
            CdpEventName::AttachedToTarget,
            json!({
                "sessionId": session_id,
                "targetInfo": info,
                "waitingForDebugger": false,
            }),
            None,
        ));
        Ok(session_id)
    }

    pub(crate) async fn load_page(&mut self, raw_url: &str) -> Result<Page, CdpError> {
        if raw_url == ABOUT_BLANK {
            let blank = Url::parse(ABOUT_BLANK).expect("valid about:blank URL");
            return Page::load_with_state(
                blank,
                "<!doctype html><html><body></body></html>",
                self.browser.state(),
            )
            .map_err(|e| CdpError::server(e.to_string()));
        }
        let mut page = self
            .browser
            .goto(raw_url)
            .await
            .map_err(|e| CdpError::server(e.to_string()))?;
        run_until_idle(
            &mut self.browser,
            &self.clock,
            &mut page,
            self.event_loop_options,
        )
        .await
        .map_err(|e| CdpError::server(e.to_string()))?;
        Ok(page)
    }

    pub(crate) async fn load_html(&mut self, base_url: &str, html: &str) -> Result<Page, CdpError> {
        let mut page = self
            .browser
            .load_html(base_url, html)
            .await
            .map_err(|e| CdpError::server(e.to_string()))?;
        run_until_idle(
            &mut self.browser,
            &self.clock,
            &mut page,
            self.event_loop_options,
        )
        .await
        .map_err(|e| CdpError::server(e.to_string()))?;
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use serde_json::Value;
    use snowkite_io::{HttpError, HttpRequest, HttpResponse, StatusCode};
    use snowkite_state_std::MemoryStateProvider;

    use super::*;
    use crate::protocol::{INVALID_PARAMS, METHOD_NOT_FOUND, SERVER_ERROR};

    struct MockTransport<F>(F);

    impl<F> HttpTransport for MockTransport<F>
    where
        F: Fn(HttpRequest) -> Result<HttpResponse, HttpError>,
    {
        type Future<'a>
            = Ready<Result<HttpResponse, HttpError>>
        where
            Self: 'a;

        fn send(&self, request: HttpRequest) -> Self::Future<'_> {
            ready((self.0)(request))
        }
    }

    #[derive(Default)]
    struct VirtualClock(AtomicU64);

    impl Clock for VirtualClock {
        type Sleep<'a> = Ready<()>;

        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }

        fn sleep(&self, duration: Duration) -> Self::Sleep<'_> {
            let delta = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
            self.0.fetch_add(delta, Ordering::Relaxed);
            ready(())
        }
    }

    async fn send_cmd<S: StateProvider, T: HttpTransport, C: Clock>(
        cdp: &mut CdpConnection<S, T, C>,
        id: u64,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> (CdpResponse, Vec<CdpEvent>) {
        let mut payload = json!({ "id": id, "method": method, "params": params });
        if let Some(sid) = session_id {
            payload["sessionId"] = json!(sid);
        }
        let frames = cdp.handle_raw(&payload.to_string()).await;
        let mut events = Vec::new();
        let mut response = None;
        for frame in frames {
            match frame {
                CdpOutgoing::Event(ev) => events.push(ev),
                CdpOutgoing::Response(resp) => response = Some(resp),
            }
        }
        (response.expect("CDP command must emit a response"), events)
    }

    #[tokio::test]
    async fn cdp_e2e_target_navigate_fetch_timer_and_runtime_evaluate() {
        let transport = MockTransport(|req: HttpRequest| match req.url.as_str() {
            "https://demo.test/" => Ok(HttpResponse {
                status: StatusCode::OK,
                headers: vec![("content-type".into(), "text/html".into())],
                set_cookies: vec![],
                location: None,
                body: br#"<!doctype html><html><head><title>CDP Demo</title></head><body>
                    <div id="out">loading</div>
                    <script>
                        setTimeout(() => {
                            fetch("/api/user").then(r => r.json()).then(u => {
                                document.getElementById("out").textContent = "hi " + u.name;
                            });
                        }, 5000);
                    </script>
                </body></html>"#
                    .to_vec(),
            }),
            "https://demo.test/api/user" => Ok(HttpResponse {
                status: StatusCode::OK,
                headers: vec![("content-type".into(), "application/json".into())],
                set_cookies: vec![],
                location: None,
                body: br#"{"name":"Snowkite"}"#.to_vec(),
            }),
            other => Err(HttpError::new(format!("unexpected URL: {other}"))),
        });

        let browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut cdp = CdpConnection::new(browser, VirtualClock::default());

        // 1. Browser.getVersion
        let (ver, _) = send_cmd(&mut cdp, 1, None, "Browser.getVersion", json!({})).await;
        assert_eq!(ver.result.unwrap()["product"], "Snowkite/0.1");

        // 2. Target discovery + createTarget + attachToTarget
        let (_, _) = send_cmd(
            &mut cdp,
            2,
            None,
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
        )
        .await;
        let (created, create_events) =
            send_cmd(&mut cdp, 3, None, "Target.createTarget", json!({})).await;
        let target_id = created.result.unwrap()["targetId"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(create_events
            .iter()
            .any(|e| e.method == "Target.targetCreated"));

        let (attached, attach_events) = send_cmd(
            &mut cdp,
            4,
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )
        .await;
        let session_id = attached.result.unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(attach_events
            .iter()
            .any(|e| e.method == "Target.attachedToTarget"));

        // 3. Enable Page & Runtime domains
        let (_, _) = send_cmd(&mut cdp, 5, Some(&session_id), "Page.enable", json!({})).await;
        let (_, rt_events) =
            send_cmd(&mut cdp, 6, Some(&session_id), "Runtime.enable", json!({})).await;
        assert!(rt_events
            .iter()
            .any(|e| e.method == "Runtime.executionContextCreated"));

        // 4. Page.navigate runs inline <script>, fast-forwards 5s timer via VirtualClock,
        //    executes fetch("/api/user"), updates DOM, and emits lifecycle events.
        let (nav, nav_events) = send_cmd(
            &mut cdp,
            7,
            Some(&session_id),
            "Page.navigate",
            json!({ "url": "https://demo.test/" }),
        )
        .await;
        assert!(nav.error.is_none());
        let nav_methods: Vec<&str> = nav_events.iter().map(|e| e.method.as_str()).collect();
        assert!(nav_methods.contains(&"Runtime.executionContextDestroyed"));
        assert!(nav_methods.contains(&"Runtime.executionContextCreated"));
        assert!(nav_methods.contains(&"Page.frameNavigated"));
        assert!(nav_methods.contains(&"Page.loadEventFired"));

        // 5. Page.getFrameTree reflects navigated URL
        let (tree, _) = send_cmd(
            &mut cdp,
            8,
            Some(&session_id),
            "Page.getFrameTree",
            json!({}),
        )
        .await;
        assert_eq!(
            tree.result.unwrap()["frameTree"]["frame"]["url"],
            "https://demo.test/"
        );

        // 6. Runtime.evaluate returns typed values and catches JS exceptions
        let (eval_text, _) = send_cmd(
            &mut cdp,
            9,
            Some(&session_id),
            "Runtime.evaluate",
            json!({
                "expression": "document.getElementById('out').textContent",
                "returnByValue": true,
            }),
        )
        .await;
        assert_eq!(
            eval_text.result.unwrap()["result"],
            json!({ "type": "string", "value": "hi Snowkite" })
        );

        let (eval_obj, _) = send_cmd(
            &mut cdp,
            10,
            Some(&session_id),
            "Runtime.evaluate",
            json!({
                "expression": "({ title: document.title, count: 42 })",
                "returnByValue": true,
            }),
        )
        .await;
        assert_eq!(
            eval_obj.result.unwrap()["result"]["value"],
            json!({ "title": "CDP Demo", "count": 42 })
        );

        let (eval_err, _) = send_cmd(
            &mut cdp,
            11,
            Some(&session_id),
            "Runtime.evaluate",
            json!({ "expression": "throw new Error('boom')" }),
        )
        .await;
        let err_payload = eval_err.result.unwrap();
        assert_eq!(err_payload["exceptionDetails"]["text"], "Uncaught");
        assert!(err_payload["exceptionDetails"]["exception"]["description"]
            .as_str()
            .unwrap()
            .contains("boom"));

        // 7. Target.closeTarget cleans up target and emits targetDestroyed
        let (closed, close_events) = send_cmd(
            &mut cdp,
            12,
            None,
            "Target.closeTarget",
            json!({ "targetId": target_id }),
        )
        .await;
        assert_eq!(closed.result.unwrap()["success"], true);
        assert!(close_events
            .iter()
            .any(|e| e.method == "Target.targetDestroyed"));
    }

    #[tokio::test]
    async fn cdp_returns_standard_errors_for_bad_json_unknown_method_and_missing_session() {
        let transport = MockTransport(|_| Err(HttpError::new("unused")));
        let browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut cdp = CdpConnection::new(browser, VirtualClock::default());

        let bad_json = cdp.handle_raw("{not json").await;
        let CdpOutgoing::Response(r) = &bad_json[0] else {
            panic!("expected response");
        };
        assert_eq!(r.error.as_ref().unwrap().code, PARSE_ERROR);

        let (unknown, _) = send_cmd(&mut cdp, 1, None, "NoSuchDomain.foo", json!({})).await;
        assert_eq!(unknown.error.as_ref().unwrap().code, METHOD_NOT_FOUND);

        let (no_session, _) = send_cmd(
            &mut cdp,
            2,
            None,
            "Page.navigate",
            json!({ "url": "https://a.test/" }),
        )
        .await;
        assert_eq!(no_session.error.as_ref().unwrap().code, SERVER_ERROR);

        let (bad_params, _) = send_cmd(&mut cdp, 3, None, "Target.attachToTarget", json!({})).await;
        assert_eq!(bad_params.error.as_ref().unwrap().code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn cdp_uses_and_closes_pages_in_any_order() {
        let transport = MockTransport(|req: HttpRequest| {
            let title = req.url.path().trim_start_matches('/').to_owned();
            Ok(HttpResponse {
                status: StatusCode::OK,
                headers: vec![("content-type".into(), "text/html".into())],
                set_cookies: vec![],
                location: None,
                body: format!("<title>{title}</title>").into_bytes(),
            })
        });
        let browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut cdp = CdpConnection::new(browser, VirtualClock::default());

        let mut pages = Vec::new();
        for (id, title) in [(1, "first"), (3, "second")] {
            let (created, _) = send_cmd(
                &mut cdp,
                id,
                None,
                "Target.createTarget",
                json!({ "url": format!("https://pages.test/{title}") }),
            )
            .await;
            let target_id = created.result.unwrap()["targetId"]
                .as_str()
                .unwrap()
                .to_string();
            let (attached, _) = send_cmd(
                &mut cdp,
                id + 1,
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await;
            let session_id = attached.result.unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_string();
            pages.push((target_id, session_id));
        }

        async fn title_of<S: StateProvider, T: HttpTransport, C: Clock>(
            cdp: &mut CdpConnection<S, T, C>,
            id: u64,
            session_id: &str,
        ) -> Value {
            let (resp, _) = send_cmd(
                cdp,
                id,
                Some(session_id),
                "Runtime.evaluate",
                json!({ "expression": "document.title", "returnByValue": true }),
            )
            .await;
            resp.result.unwrap()["result"]["value"].clone()
        }

        // The first page's isolate is used after the second one was created.
        assert_eq!(title_of(&mut cdp, 10, &pages[0].1).await, "first");
        assert_eq!(title_of(&mut cdp, 11, &pages[1].1).await, "second");

        // Closing the first page drops its isolate before the newer one.
        let (closed, _) = send_cmd(
            &mut cdp,
            12,
            None,
            "Target.closeTarget",
            json!({ "targetId": pages[0].0 }),
        )
        .await;
        assert!(closed.error.is_none());
        assert_eq!(title_of(&mut cdp, 13, &pages[1].1).await, "second");
    }
}
