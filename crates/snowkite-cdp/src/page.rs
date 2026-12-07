//! CDP `Page` domain handlers.

use serde::Deserialize;
use serde_json::{json, Value};
use snowkite_io::{Clock, HttpTransport};
use snowkite_state::StateProvider;

use crate::connection::CdpConnection;
use crate::protocol::{parse_params, CdpError, CdpEvent, CdpEventName};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageMethod {
    Enable,
    Disable,
    Navigate,
    SetDocumentContent,
    GetFrameTree,
    SetLifecycleEventsEnabled,
    AddScriptToEvaluateOnNewDocument,
    CreateIsolatedWorld,
}

impl PageMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "navigate" => Some(Self::Navigate),
            "setDocumentContent" => Some(Self::SetDocumentContent),
            "getFrameTree" => Some(Self::GetFrameTree),
            "setLifecycleEventsEnabled" => Some(Self::SetLifecycleEventsEnabled),
            "addScriptToEvaluateOnNewDocument" => Some(Self::AddScriptToEvaluateOnNewDocument),
            "createIsolatedWorld" => Some(Self::CreateIsolatedWorld),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct NavigateParams {
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetDocumentContentParams {
    #[serde(default)]
    frame_id: Option<String>,
    html: String,
}

#[derive(Deserialize)]
struct LifecycleParams {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddScriptParams {
    #[serde(default)]
    world_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IsolatedWorldParams {
    #[serde(default)]
    world_name: Option<String>,
}

impl<S: StateProvider, T: HttpTransport, C: Clock> CdpConnection<S, T, C> {
    pub(crate) async fn dispatch_page(
        &mut self,
        method: PageMethod,
        session_id: Option<&str>,
        params: Value,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        match method {
            PageMethod::Enable => self.cmd_page_set_enabled(session_id, true),
            PageMethod::Disable => self.cmd_page_set_enabled(session_id, false),
            PageMethod::Navigate => {
                let p: NavigateParams = parse_params(params)?;
                self.cmd_page_navigate(session_id, &p.url, events).await
            }
            PageMethod::SetDocumentContent => {
                let p: SetDocumentContentParams = parse_params(params)?;
                self.cmd_page_set_document_content(
                    session_id,
                    p.frame_id.as_deref(),
                    &p.html,
                    events,
                )
                .await
            }
            PageMethod::GetFrameTree => self.cmd_page_get_frame_tree(session_id),
            PageMethod::SetLifecycleEventsEnabled => {
                let p: LifecycleParams = parse_params(params)?;
                let idx = self.resolve_target_idx(session_id)?;
                self.targets[idx].lifecycle_events_enabled = p.enabled;
                Ok(json!({}))
            }
            PageMethod::AddScriptToEvaluateOnNewDocument => {
                let p: AddScriptParams = parse_params(params)?;
                self.cmd_page_add_script(session_id, p.world_name, events)
            }
            PageMethod::CreateIsolatedWorld => {
                let p: IsolatedWorldParams = parse_params(params)?;
                self.cmd_page_create_isolated_world(session_id, p.world_name, events)
            }
        }
    }

    fn cmd_page_set_enabled(
        &mut self,
        session_id: Option<&str>,
        enabled: bool,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        self.targets[idx].page_events_enabled = enabled;
        Ok(json!({}))
    }

    fn ensure_isolated_world(
        &mut self,
        idx: usize,
        session_id: Option<&str>,
        name: &str,
        events: &mut Vec<CdpEvent>,
    ) -> u64 {
        if !name.is_empty() {
            if let Some(&(_, existing_id)) = self.targets[idx]
                .utility_worlds
                .iter()
                .find(|(n, _)| n == name)
            {
                return existing_id;
            }
        }
        let ctx_id = self.alloc_id();
        let target = &mut self.targets[idx];
        if !name.is_empty() {
            target.utility_worlds.push((name.to_owned(), ctx_id));
        }
        if target.runtime_events_enabled {
            events.push(CdpEvent::new(
                CdpEventName::ExecutionContextCreated,
                json!({ "context": target.world_context_info(ctx_id, name) }),
                session_id.map(str::to_owned),
            ));
        }
        ctx_id
    }

    fn cmd_page_add_script(
        &mut self,
        session_id: Option<&str>,
        world_name: Option<String>,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let identifier = format!("script-{}", self.alloc_id());

        if let Some(name) = world_name.filter(|s| !s.is_empty()) {
            self.ensure_isolated_world(idx, session_id, &name, events);
        }

        Ok(json!({ "identifier": identifier }))
    }

    fn cmd_page_create_isolated_world(
        &mut self,
        session_id: Option<&str>,
        world_name: Option<String>,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let name = world_name.unwrap_or_default();
        let ctx_id = self.ensure_isolated_world(idx, session_id, &name, events);
        Ok(json!({ "executionContextId": ctx_id }))
    }

    async fn cmd_page_navigate(
        &mut self,
        session_id: Option<&str>,
        url: &str,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;

        // Drop the previous V8 OwnedIsolate before creating the next one on the same thread.
        self.targets[idx].page = None;
        let new_page = self.load_page(url).await?;
        let (frame_id, loader_id) =
            self.replace_target_page(idx, session_id, new_page, true, events);

        Ok(json!({
            "frameId": frame_id,
            "loaderId": loader_id,
        }))
    }

    async fn cmd_page_set_document_content(
        &mut self,
        session_id: Option<&str>,
        frame_id: Option<&str>,
        html: &str,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        if let Some(fid) = frame_id {
            if self.targets[idx].frame_id != fid {
                return Err(CdpError::server(format!("unknown frameId `{fid}`")));
            }
        }
        let base_url = self.targets[idx]
            .page
            .as_ref()
            .map(|p| p.url().as_str().to_string())
            .unwrap_or_else(|| crate::connection::ABOUT_BLANK.to_string());

        // Drop the previous V8 OwnedIsolate before creating the next one on the same thread.
        self.targets[idx].page = None;
        let new_page = self.load_html(&base_url, html).await?;
        self.replace_target_page(idx, session_id, new_page, false, events);

        Ok(json!({}))
    }

    fn replace_target_page(
        &mut self,
        idx: usize,
        session_id: Option<&str>,
        new_page: snowkite_runtime::Page,
        emit_frame_navigated: bool,
        events: &mut Vec<CdpEvent>,
    ) -> (String, String) {
        let new_loader_id = format!("loader-{}", self.alloc_id());
        let new_context_id = self.alloc_id();
        let world_names: Vec<String> = self.targets[idx]
            .utility_worlds
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        let new_worlds: Vec<(String, u64)> = world_names
            .into_iter()
            .map(|n| (n, self.alloc_id()))
            .collect();

        let target = &mut self.targets[idx];
        let old_context_id = target.context_id;
        let old_worlds = std::mem::replace(&mut target.utility_worlds, new_worlds);
        target.page = Some(new_page);
        target.loader_id = new_loader_id.clone();
        target.context_id = new_context_id;

        let sid = session_id.map(str::to_owned);
        let ts = self.clock.now_ms() as f64 / 1000.0;

        if target.runtime_events_enabled {
            events.push(CdpEvent::new(
                CdpEventName::ExecutionContextDestroyed,
                json!({ "executionContextId": old_context_id }),
                sid.clone(),
            ));
            for (_, old_id) in old_worlds {
                events.push(CdpEvent::new(
                    CdpEventName::ExecutionContextDestroyed,
                    json!({ "executionContextId": old_id }),
                    sid.clone(),
                ));
            }
            events.push(CdpEvent::new(
                CdpEventName::ExecutionContextCreated,
                json!({ "context": target.execution_context_info() }),
                sid.clone(),
            ));
            for (name, ctx_id) in &target.utility_worlds {
                events.push(CdpEvent::new(
                    CdpEventName::ExecutionContextCreated,
                    json!({ "context": target.world_context_info(*ctx_id, name) }),
                    sid.clone(),
                ));
            }
        }
        self.flush_console_events(idx, session_id, events);
        let target = &self.targets[idx];
        if target.page_events_enabled {
            if emit_frame_navigated {
                events.push(CdpEvent::new(
                    CdpEventName::FrameNavigated,
                    json!({ "frame": target.frame_info() }),
                    sid.clone(),
                ));
            }
            if target.lifecycle_events_enabled {
                let phases: &[&str] = if emit_frame_navigated {
                    &["commit", "DOMContentLoaded", "load"]
                } else {
                    &["DOMContentLoaded", "load"]
                };
                for phase in phases {
                    events.push(CdpEvent::new(
                        CdpEventName::LifecycleEvent,
                        json!({
                            "frameId": target.frame_id,
                            "loaderId": target.loader_id,
                            "name": phase,
                            "timestamp": ts,
                        }),
                        sid.clone(),
                    ));
                }
            }
            events.push(CdpEvent::new(
                CdpEventName::LoadEventFired,
                json!({ "timestamp": ts }),
                sid,
            ));
        }

        (target.frame_id.clone(), new_loader_id)
    }

    fn cmd_page_get_frame_tree(&self, session_id: Option<&str>) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        Ok(json!({
            "frameTree": {
                "frame": self.targets[idx].frame_info(),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};

    use serde_json::json;
    use snowkite_io::{HttpError, HttpRequest, HttpResponse, HttpTransport, StatusCode};
    use snowkite_io_std::TokioClock;
    use snowkite_runtime::Browser;
    use snowkite_state_std::MemoryStateProvider;

    use crate::connection::CdpConnection;
    use crate::protocol::{CdpOutgoing, CdpRequest};

    struct DummyTransport;

    impl HttpTransport for DummyTransport {
        type Future<'a>
            = Ready<Result<HttpResponse, HttpError>>
        where
            Self: 'a;

        fn send(&self, _request: HttpRequest) -> Self::Future<'_> {
            ready(Ok(HttpResponse {
                status: StatusCode::OK,
                headers: Vec::new(),
                set_cookies: Vec::new(),
                location: None,
                body: b"ok".to_vec(),
            }))
        }
    }

    #[tokio::test]
    async fn page_set_document_content_replaces_dom_and_emits_lifecycle() {
        let browser = Browser::new(MemoryStateProvider::new(), DummyTransport);
        let mut conn = CdpConnection::new(browser, TokioClock::new());

        let created = conn
            .handle_request(CdpRequest {
                id: 1,
                method: "Target.createTarget".to_string(),
                params: json!({ "url": "about:blank" }),
                session_id: None,
            })
            .await;
        let target_id = match created.last() {
            Some(CdpOutgoing::Response(r)) => r.result.as_ref().unwrap()["targetId"]
                .as_str()
                .unwrap()
                .to_string(),
            _ => panic!("missing createTarget response"),
        };

        let attached = conn
            .handle_request(CdpRequest {
                id: 2,
                method: "Target.attachToTarget".to_string(),
                params: json!({ "targetId": target_id }),
                session_id: None,
            })
            .await;
        let session_id = match attached.last() {
            Some(CdpOutgoing::Response(r)) => r.result.as_ref().unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_string(),
            _ => panic!("missing attachToTarget response"),
        };

        let _ = conn
            .handle_request(CdpRequest {
                id: 3,
                method: "Page.enable".to_string(),
                params: json!({}),
                session_id: Some(session_id.clone()),
            })
            .await;

        let out = conn
            .handle_request(CdpRequest {
                id: 4,
                method: "Page.setDocumentContent".to_string(),
                params: json!({
                    "frameId": target_id,
                    "html": "<html><head><title>Injected</title></head><body><p id='x'>hi</p></body></html>"
                }),
                session_id: Some(session_id.clone()),
            })
            .await;
        assert!(matches!(out.last(), Some(CdpOutgoing::Response(r)) if r.error.is_none()));
        assert!(out.iter().any(|m| matches!(
            m,
            CdpOutgoing::Event(ev) if ev.method == "Page.loadEventFired"
        )));

        let eval = conn
            .handle_request(CdpRequest {
                id: 5,
                method: "Runtime.evaluate".to_string(),
                params: json!({
                    "expression": "document.title + '|' + document.getElementById('x').textContent",
                    "returnByValue": true
                }),
                session_id: Some(session_id),
            })
            .await;
        match eval.last() {
            Some(CdpOutgoing::Response(r)) => {
                assert_eq!(r.result.as_ref().unwrap()["result"]["value"], "Injected|hi");
            }
            _ => panic!("missing Runtime.evaluate response"),
        }
    }

    #[tokio::test]
    async fn page_create_isolated_world_reuses_named_world_without_duplicate_events() {
        let browser = Browser::new(MemoryStateProvider::new(), DummyTransport);
        let mut conn = CdpConnection::new(browser, TokioClock::new());

        let created = conn
            .handle_request(CdpRequest {
                id: 1,
                method: "Target.createTarget".to_string(),
                params: json!({ "url": "about:blank" }),
                session_id: None,
            })
            .await;
        let target_id = match created.last() {
            Some(CdpOutgoing::Response(r)) => r.result.as_ref().unwrap()["targetId"]
                .as_str()
                .unwrap()
                .to_string(),
            _ => panic!("missing createTarget response"),
        };

        let attached = conn
            .handle_request(CdpRequest {
                id: 2,
                method: "Target.attachToTarget".to_string(),
                params: json!({ "targetId": target_id }),
                session_id: None,
            })
            .await;
        let session_id = match attached.last() {
            Some(CdpOutgoing::Response(r)) => r.result.as_ref().unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_string(),
            _ => panic!("missing attachToTarget response"),
        };

        let _ = conn
            .handle_request(CdpRequest {
                id: 3,
                method: "Runtime.enable".to_string(),
                params: json!({}),
                session_id: Some(session_id.clone()),
            })
            .await;

        // Registering a named world via addScriptToEvaluateOnNewDocument emits one context.
        let added = conn
            .handle_request(CdpRequest {
                id: 4,
                method: "Page.addScriptToEvaluateOnNewDocument".to_string(),
                params: json!({
                    "source": "",
                    "worldName": "__playwright_utility_world__"
                }),
                session_id: Some(session_id.clone()),
            })
            .await;
        let created_ctx_id = added
            .iter()
            .find_map(|m| match m {
                CdpOutgoing::Event(ev) if ev.method == "Runtime.executionContextCreated" => {
                    ev.params["context"]["id"].as_u64()
                }
                _ => None,
            })
            .expect("expected executionContextCreated for new named world");

        // Subsequent createIsolatedWorld with the same worldName must reuse the id and emit no event.
        let reused = conn
            .handle_request(CdpRequest {
                id: 5,
                method: "Page.createIsolatedWorld".to_string(),
                params: json!({
                    "frameId": target_id,
                    "worldName": "__playwright_utility_world__"
                }),
                session_id: Some(session_id.clone()),
            })
            .await;
        assert!(
            !reused.iter().any(|m| matches!(
                m,
                CdpOutgoing::Event(ev) if ev.method == "Runtime.executionContextCreated"
            )),
            "reusing a named isolated world must not emit a duplicate executionContextCreated"
        );
        let reused_ctx_id = match reused.last() {
            Some(CdpOutgoing::Response(r)) => {
                r.result.as_ref().unwrap()["executionContextId"].as_u64()
            }
            _ => None,
        };
        assert_eq!(reused_ctx_id, Some(created_ctx_id));

        // Anonymous (empty worldName) isolated worlds still allocate distinct ids each time.
        let anon1 = conn
            .handle_request(CdpRequest {
                id: 6,
                method: "Page.createIsolatedWorld".to_string(),
                params: json!({ "frameId": target_id }),
                session_id: Some(session_id.clone()),
            })
            .await;
        let anon2 = conn
            .handle_request(CdpRequest {
                id: 7,
                method: "Page.createIsolatedWorld".to_string(),
                params: json!({ "frameId": target_id }),
                session_id: Some(session_id),
            })
            .await;
        let id1 = match anon1.last() {
            Some(CdpOutgoing::Response(r)) => {
                r.result.as_ref().unwrap()["executionContextId"].as_u64()
            }
            _ => None,
        };
        let id2 = match anon2.last() {
            Some(CdpOutgoing::Response(r)) => {
                r.result.as_ref().unwrap()["executionContextId"].as_u64()
            }
            _ => None,
        };
        assert_ne!(id1, id2);
        assert_ne!(id1, Some(created_ctx_id));
    }
}
