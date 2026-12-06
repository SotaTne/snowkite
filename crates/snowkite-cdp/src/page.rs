//! CDP `Page` domain handlers.

use serde::Deserialize;
use serde_json::{json, Value};
use snowkite_io::{Clock, HttpTransport};
use snowkite_runtime::run_until_idle;
use snowkite_state::StateProvider;

use crate::connection::CdpConnection;
use crate::protocol::{parse_params, CdpError, CdpEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageMethod {
    Enable,
    Disable,
    Navigate,
    GetFrameTree,
}

impl PageMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "navigate" => Some(Self::Navigate),
            "getFrameTree" => Some(Self::GetFrameTree),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct NavigateParams {
    url: String,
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

    async fn cmd_page_navigate(
        &mut self,
        session_id: Option<&str>,
        url: &str,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;

        // Drop the previous V8 OwnedIsolate before creating the next one on the same thread.
        self.targets[idx].page = None;

        let mut new_page = self.load_page(url).await?;
        if url != "about:blank" {
            run_until_idle(
                &mut self.browser,
                &self.clock,
                &mut new_page,
                self.event_loop_options,
            )
            .await
            .map_err(|e| CdpError::server(e.to_string()))?;
        }

        let new_loader_id = format!("loader-{}", self.alloc_id());
        let new_context_id = self.alloc_id();

        let target = &mut self.targets[idx];
        let old_context_id = target.context_id;
        target.page = Some(new_page);
        target.loader_id = new_loader_id.clone();
        target.context_id = new_context_id;

        let sid = session_id.map(str::to_owned);
        if target.runtime_events_enabled {
            events.push(CdpEvent::new(
                "Runtime.executionContextDestroyed",
                json!({ "executionContextId": old_context_id }),
                sid.clone(),
            ));
            events.push(CdpEvent::new(
                "Runtime.executionContextCreated",
                json!({ "context": target.execution_context_info() }),
                sid.clone(),
            ));
        }
        if target.page_events_enabled {
            events.push(CdpEvent::new(
                "Page.frameNavigated",
                json!({ "frame": target.frame_info() }),
                sid.clone(),
            ));
            events.push(CdpEvent::new(
                "Page.loadEventFired",
                json!({ "timestamp": self.clock.now_ms() as f64 / 1000.0 }),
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
