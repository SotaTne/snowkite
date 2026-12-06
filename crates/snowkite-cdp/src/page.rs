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

    fn cmd_page_add_script(
        &mut self,
        session_id: Option<&str>,
        world_name: Option<String>,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let identifier = format!("script-{}", self.alloc_id());

        if let Some(name) = world_name.filter(|s| !s.is_empty()) {
            let exists = self.targets[idx]
                .utility_worlds
                .iter()
                .any(|(n, _)| n == &name);
            if !exists {
                let ctx_id = self.alloc_id();
                let target = &mut self.targets[idx];
                target.utility_worlds.push((name.clone(), ctx_id));
                if target.runtime_events_enabled {
                    events.push(CdpEvent::new(
                        CdpEventName::ExecutionContextCreated,
                        json!({ "context": target.world_context_info(ctx_id, &name) }),
                        session_id.map(str::to_owned),
                    ));
                }
            }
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
        let ctx_id = self.alloc_id();
        let target = &mut self.targets[idx];
        if !name.is_empty() {
            target.utility_worlds.push((name.clone(), ctx_id));
        }
        if target.runtime_events_enabled {
            events.push(CdpEvent::new(
                CdpEventName::ExecutionContextCreated,
                json!({ "context": target.world_context_info(ctx_id, &name) }),
                session_id.map(str::to_owned),
            ));
        }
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
        if target.page_events_enabled {
            events.push(CdpEvent::new(
                CdpEventName::FrameNavigated,
                json!({ "frame": target.frame_info() }),
                sid.clone(),
            ));
            if target.lifecycle_events_enabled {
                for phase in ["commit", "DOMContentLoaded", "load"] {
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

        Ok(json!({
            "frameId": target.frame_id,
            "loaderId": new_loader_id,
        }))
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
