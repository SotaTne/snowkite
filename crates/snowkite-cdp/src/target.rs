//! CDP `Target` domain handlers.

use serde::Deserialize;
use serde_json::{json, Value};
use snowkite_io::{Clock, HttpTransport};
use snowkite_state::StateProvider;

use crate::connection::{CdpConnection, TargetEntry};
use crate::protocol::{parse_params, CdpError, CdpEvent, CdpEventName};
use snowkite_control::{load_page, PageTarget, ABOUT_BLANK};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetMethod {
    GetTargets,
    GetTargetInfo,
    CreateTarget,
    AttachToTarget,
    AttachToBrowserTarget,
    DetachFromTarget,
    CloseTarget,
    SetDiscoverTargets,
    SetAutoAttach,
}

impl TargetMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "getTargets" => Some(Self::GetTargets),
            "getTargetInfo" => Some(Self::GetTargetInfo),
            "createTarget" => Some(Self::CreateTarget),
            "attachToTarget" => Some(Self::AttachToTarget),
            "attachToBrowserTarget" => Some(Self::AttachToBrowserTarget),
            "detachFromTarget" => Some(Self::DetachFromTarget),
            "closeTarget" => Some(Self::CloseTarget),
            "setDiscoverTargets" => Some(Self::SetDiscoverTargets),
            "setAutoAttach" => Some(Self::SetAutoAttach),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetTargetInfoParams {
    #[serde(default)]
    target_id: Option<String>,
}

#[derive(Deserialize)]
struct CreateTargetParams {
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TargetIdParams {
    target_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetachParams {
    session_id: String,
}

#[derive(Deserialize)]
struct SetDiscoverParams {
    #[serde(default)]
    discover: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetAutoAttachParams {
    #[serde(default)]
    auto_attach: bool,
}

impl<S: StateProvider, T: HttpTransport, C: Clock> CdpConnection<S, T, C> {
    pub(crate) async fn dispatch_target(
        &mut self,
        method: TargetMethod,
        params: Value,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        match method {
            TargetMethod::GetTargets => Ok(self.cmd_target_get_targets()),
            TargetMethod::GetTargetInfo => {
                let p: GetTargetInfoParams = parse_params(params)?;
                Ok(self.cmd_target_get_target_info(p.target_id.as_deref()))
            }
            TargetMethod::CreateTarget => {
                let p: CreateTargetParams = parse_params(params)?;
                self.cmd_target_create(p.url.as_deref(), events).await
            }
            TargetMethod::AttachToTarget => {
                let p: TargetIdParams = parse_params(params)?;
                let session_id = self.attach_target_internal(&p.target_id, events)?;
                Ok(json!({ "sessionId": session_id }))
            }
            TargetMethod::AttachToBrowserTarget => {
                let session_id = format!("browser-session-{}", self.alloc_id());
                Ok(json!({ "sessionId": session_id }))
            }
            TargetMethod::DetachFromTarget => {
                let p: DetachParams = parse_params(params)?;
                if let Some(target_id) = self.sessions.remove(&p.session_id) {
                    events.push(CdpEvent::new(
                        CdpEventName::DetachedFromTarget,
                        json!({ "sessionId": p.session_id, "targetId": target_id }),
                        None,
                    ));
                }
                Ok(json!({}))
            }
            TargetMethod::CloseTarget => {
                let p: TargetIdParams = parse_params(params)?;
                Ok(self.cmd_target_close(&p.target_id, events))
            }
            TargetMethod::SetDiscoverTargets => {
                let p: SetDiscoverParams = parse_params(params)?;
                Ok(self.cmd_target_set_discover(p.discover, events))
            }
            TargetMethod::SetAutoAttach => {
                let p: SetAutoAttachParams = parse_params(params)?;
                Ok(self.cmd_target_set_auto_attach(p.auto_attach, events))
            }
        }
    }

    fn cmd_target_get_target_info(&self, target_id: Option<&str>) -> Value {
        if let Some(tid) = target_id {
            if let Some(target) = self.targets.iter().find(|t| t.target.id() == tid) {
                return json!({ "targetInfo": target.target_info(self.target_attached(tid)) });
            }
        }
        json!({
            "targetInfo": {
                "targetId": "browser",
                "type": "browser",
                "title": "",
                "url": "",
                "attached": true,
                "canAccessOpener": false,
            }
        })
    }

    fn cmd_target_get_targets(&self) -> Value {
        let infos: Vec<_> = self
            .targets
            .iter()
            .map(|t| t.target_info(self.target_attached(t.target.id())))
            .collect();
        json!({ "targetInfos": infos })
    }

    async fn cmd_target_create(
        &mut self,
        url: Option<&str>,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let raw_url = url.filter(|s| !s.is_empty()).unwrap_or(ABOUT_BLANK);
        let page = load_page(
            &mut self.browser,
            &self.clock,
            self.event_loop_options,
            raw_url,
        )
        .await
        .map_err(|err| CdpError::server(err.to_string()))?;

        let seq = self.alloc_id();
        let target_id = format!("target-{seq}");
        let entry = TargetEntry {
            target: PageTarget::new(target_id.clone(), page),
            frame_id: target_id.clone(),
            loader_id: format!("loader-{seq}"),
            context_id: self.alloc_id(),

            page_events_enabled: false,
            lifecycle_events_enabled: false,
            runtime_events_enabled: false,
            utility_worlds: Vec::new(),
        };
        if self.discover_targets {
            events.push(CdpEvent::new(
                CdpEventName::TargetCreated,
                json!({ "targetInfo": entry.target_info(false) }),
                None,
            ));
        }
        self.targets.push(entry);

        if self.auto_attach {
            let _ = self.attach_target_internal(&target_id, events);
        }

        Ok(json!({ "targetId": target_id }))
    }

    fn cmd_target_close(&mut self, target_id: &str, events: &mut Vec<CdpEvent>) -> Value {
        let Some(pos) = self.targets.iter().position(|t| t.target.id() == target_id) else {
            return json!({ "success": false });
        };
        self.targets.remove(pos);

        let detached: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, tid)| tid.as_str() == target_id)
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in detached {
            self.sessions.remove(&sid);
            events.push(CdpEvent::new(
                CdpEventName::DetachedFromTarget,
                json!({ "sessionId": sid, "targetId": target_id }),
                None,
            ));
        }
        if self.discover_targets {
            events.push(CdpEvent::new(
                CdpEventName::TargetDestroyed,
                json!({ "targetId": target_id }),
                None,
            ));
        }
        json!({ "success": true })
    }

    fn cmd_target_set_discover(&mut self, discover: bool, events: &mut Vec<CdpEvent>) -> Value {
        self.discover_targets = discover;
        if discover {
            for entry in &self.targets {
                let attached = self.target_attached(entry.target.id());
                events.push(CdpEvent::new(
                    CdpEventName::TargetCreated,
                    json!({ "targetInfo": entry.target_info(attached) }),
                    None,
                ));
            }
        }
        json!({})
    }

    fn cmd_target_set_auto_attach(
        &mut self,
        auto_attach: bool,
        events: &mut Vec<CdpEvent>,
    ) -> Value {
        self.auto_attach = auto_attach;
        if auto_attach {
            let unattached: Vec<String> = self
                .targets
                .iter()
                .filter(|t| !self.target_attached(t.target.id()))
                .map(|t| t.target.id().to_owned())
                .collect();
            for tid in unattached {
                let _ = self.attach_target_internal(&tid, events);
            }
        }
        json!({})
    }
}
