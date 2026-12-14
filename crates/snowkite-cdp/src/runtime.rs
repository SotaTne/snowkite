//! CDP `Runtime` domain handlers.
//!
//! Converts typed [`snowkite_runtime::JsValue`] values directly from V8 into
//! typed CDP [`RemoteObject`] / [`ExceptionDetails`] structs with zero raw JS
//! wrapper strings.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use snowkite_io::{Clock, HttpTransport};
use snowkite_runtime::{JsCallArg, JsValue, PageLifecycleEvent};
use snowkite_state::StateProvider;

use crate::connection::CdpConnection;
use crate::protocol::{parse_params, CdpError, CdpEvent, CdpEventName};

const OBJECT_ID_PREFIX: &str = "obj-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeMethod {
    Enable,
    Disable,
    Evaluate,
    CallFunctionOn,
    ReleaseObject,
    RunIfWaitingForDebugger,
}

impl RuntimeMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "evaluate" => Some(Self::Evaluate),
            "callFunctionOn" => Some(Self::CallFunctionOn),
            "releaseObject" => Some(Self::ReleaseObject),
            "runIfWaitingForDebugger" => Some(Self::RunIfWaitingForDebugger),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvaluateParams {
    expression: String,
    #[serde(default)]
    return_by_value: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallArgumentParam {
    #[serde(default)]
    value: Option<Value>,
    #[serde(default)]
    object_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallFunctionOnParams {
    function_declaration: String,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    arguments: Vec<CallArgumentParam>,
    #[serde(default)]
    return_by_value: bool,
    #[serde(default)]
    await_promise: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseObjectParams {
    object_id: String,
}

fn parse_object_id(raw: &str) -> Result<u64, CdpError> {
    raw.strip_prefix(OBJECT_ID_PREFIX)
        .and_then(|num| num.parse::<u64>().ok())
        .ok_or_else(|| CdpError::invalid_params(format!("invalid objectId `{raw}`")))
}

fn format_object_id(id: u64) -> String {
    format!("{OBJECT_ID_PREFIX}{id}")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteObject {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtype: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unserializable_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    object_id: Option<String>,
}

impl RemoteObject {
    fn error(description: String) -> Self {
        Self {
            kind: "object",
            subtype: Some("error"),
            value: None,
            unserializable_value: None,
            description: Some(description),
            object_id: None,
        }
    }

    fn from_js_value(value: JsValue, return_by_value: bool, object_id: Option<u64>) -> Self {
        let oid = (!return_by_value)
            .then(|| object_id.map(format_object_id))
            .flatten();
        match value {
            JsValue::Undefined => Self {
                kind: "undefined",
                subtype: None,
                value: None,
                unserializable_value: None,
                description: None,
                object_id: None,
            },
            JsValue::Null => Self {
                kind: "object",
                subtype: Some("null"),
                value: Some(Value::Null),
                unserializable_value: None,
                description: None,
                object_id: None,
            },
            JsValue::Bool(b) => Self {
                kind: "boolean",
                subtype: None,
                value: Some(Value::Bool(b)),
                unserializable_value: None,
                description: None,
                object_id: None,
            },
            JsValue::Number(n) => {
                if n.is_nan() {
                    Self::unserializable("number", "NaN", "NaN")
                } else if n.is_infinite() {
                    let label = if n.is_sign_positive() {
                        "Infinity"
                    } else {
                        "-Infinity"
                    };
                    Self::unserializable("number", label, label)
                } else if n == 0.0 && n.is_sign_negative() {
                    Self::unserializable("number", "-0", "-0")
                } else if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                    Self {
                        kind: "number",
                        subtype: None,
                        value: Some(json!(n as i64)),
                        unserializable_value: None,
                        description: None,
                        object_id: None,
                    }
                } else {
                    Self {
                        kind: "number",
                        subtype: None,
                        value: Some(json!(n)),
                        unserializable_value: None,
                        description: None,
                        object_id: None,
                    }
                }
            }
            JsValue::String(s) => Self {
                kind: "string",
                subtype: None,
                value: Some(Value::String(s)),
                unserializable_value: None,
                description: None,
                object_id: None,
            },
            JsValue::Function { description } => Self::described("function", description, oid),
            JsValue::Symbol { description } => Self::described("symbol", description, oid),
            JsValue::BigInt { description } => {
                Self::unserializable("bigint", format!("{description}n"), description)
            }
            JsValue::Object { description, json } => {
                if return_by_value {
                    if let Some(raw) = json {
                        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                            return Self {
                                kind: "object",
                                subtype: None,
                                value: Some(parsed),
                                unserializable_value: None,
                                description: None,
                                object_id: None,
                            };
                        }
                    }
                }
                Self::described("object", description, oid)
            }
        }
    }

    fn described(kind: &'static str, description: String, object_id: Option<String>) -> Self {
        Self {
            kind,
            subtype: None,
            value: None,
            unserializable_value: None,
            description: Some(description),
            object_id,
        }
    }

    fn unserializable(
        kind: &'static str,
        unserializable: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            subtype: None,
            value: None,
            unserializable_value: Some(unserializable.into()),
            description: Some(description.into()),
            object_id: None,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExceptionDetails {
    exception_id: u64,
    text: &'static str,
    line_number: u32,
    column_number: u32,
    exception: RemoteObject,
}

impl<S: StateProvider, T: HttpTransport, C: Clock> CdpConnection<S, T, C> {
    pub(crate) fn dispatch_runtime(
        &mut self,
        method: RuntimeMethod,
        session_id: Option<&str>,
        params: Value,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        match method {
            RuntimeMethod::Enable => self.cmd_runtime_enable(session_id, events),
            RuntimeMethod::Disable => self.cmd_runtime_disable(session_id),
            RuntimeMethod::Evaluate => {
                let p: EvaluateParams = parse_params(params)?;
                self.cmd_runtime_evaluate(session_id, &p, events)
            }
            RuntimeMethod::CallFunctionOn => {
                let p: CallFunctionOnParams = parse_params(params)?;
                self.cmd_runtime_call_function_on(session_id, &p, events)
            }
            RuntimeMethod::ReleaseObject => {
                let p: ReleaseObjectParams = parse_params(params)?;
                let idx = self.resolve_target_idx(session_id)?;
                if let (Ok(id), Some(page)) = (
                    parse_object_id(&p.object_id),
                    self.targets[idx].target.page_mut(),
                ) {
                    page.release_object(id);
                }
                Ok(json!({}))
            }
            RuntimeMethod::RunIfWaitingForDebugger => Ok(json!({})),
        }
    }

    fn cmd_runtime_enable(
        &mut self,
        session_id: Option<&str>,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let target = &mut self.targets[idx];
        target.runtime_events_enabled = true;
        events.push(CdpEvent::new(
            CdpEventName::ExecutionContextCreated,
            json!({ "context": target.execution_context_info() }),
            session_id.map(str::to_owned),
        ));
        self.flush_console_events(idx, session_id, events);
        Ok(json!({}))
    }

    fn cmd_runtime_disable(&mut self, session_id: Option<&str>) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        self.targets[idx].runtime_events_enabled = false;
        Ok(json!({}))
    }

    fn cmd_runtime_evaluate(
        &mut self,
        session_id: Option<&str>,
        params: &EvaluateParams,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let page = self.targets[idx]
            .target
            .page_mut()
            .ok_or_else(|| CdpError::server("target has no active page"))?;

        let retain = !params.return_by_value;
        let eval_res = page.eval_with_object_id(&params.expression, retain);
        let _ = page.sync_state(self.browser.state_mut());
        self.flush_console_events(idx, session_id, events);
        self.flush_lifecycle_events(idx, session_id, events);
        Ok(self.format_eval_result(eval_res, params.return_by_value))
    }

    fn cmd_runtime_call_function_on(
        &mut self,
        session_id: Option<&str>,
        params: &CallFunctionOnParams,
        events: &mut Vec<CdpEvent>,
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let this_id = params
            .object_id
            .as_deref()
            .map(parse_object_id)
            .transpose()?;

        let mut call_args = Vec::with_capacity(params.arguments.len());
        for arg in &params.arguments {
            if let Some(oid) = arg.object_id.as_deref() {
                call_args.push(JsCallArg::ObjectId(parse_object_id(oid)?));
            } else if let Some(val) = &arg.value {
                call_args.push(JsCallArg::Json(val.to_string()));
            } else {
                call_args.push(JsCallArg::Undefined);
            }
        }

        let page = self.targets[idx]
            .target
            .page_mut()
            .ok_or_else(|| CdpError::server("target has no active page"))?;

        let retain = !params.return_by_value;
        let eval_res = page.call_function_on(
            &params.function_declaration,
            this_id,
            &call_args,
            params.await_promise,
            retain,
        );
        let _ = page.sync_state(self.browser.state_mut());
        self.flush_console_events(idx, session_id, events);
        self.flush_lifecycle_events(idx, session_id, events);
        Ok(self.format_eval_result(eval_res, params.return_by_value))
    }

    pub(crate) fn flush_console_events(
        &self,
        idx: usize,
        session_id: Option<&str>,
        events: &mut Vec<CdpEvent>,
    ) {
        let entry = &self.targets[idx];
        let Some(page) = entry.target.page() else {
            return;
        };
        let messages = page.drain_console_messages();
        if !entry.runtime_events_enabled || messages.is_empty() {
            return;
        }
        let sid = session_id.map(str::to_owned);
        let ts = self.clock.now_ms() as f64;
        for msg in messages {
            let api_type = cdp_console_type(&msg.kind);
            let args: Vec<RemoteObject> = msg
                .args
                .into_iter()
                .map(|val| RemoteObject::from_js_value(val, false, None))
                .collect();
            events.push(CdpEvent::new(
                CdpEventName::ConsoleApiCalled,
                json!({
                    "type": api_type,
                    "args": args,
                    "executionContextId": entry.context_id,
                    "timestamp": ts,
                }),
                sid.clone(),
            ));
        }
    }

    fn flush_lifecycle_events(
        &mut self,
        idx: usize,
        session_id: Option<&str>,
        events: &mut Vec<CdpEvent>,
    ) {
        let Some(page) = self.targets[idx].target.page_mut() else {
            return;
        };
        let drained = page.drain_lifecycle_events().unwrap_or_default();
        let target = &self.targets[idx];
        if drained.is_empty() || !target.page_events_enabled {
            return;
        }
        let sid = session_id.map(str::to_owned);
        let ts = self.clock.now_ms() as f64 / 1000.0;
        let mut saw_load = false;
        for phase in drained {
            if phase == PageLifecycleEvent::Load {
                saw_load = true;
            }
            if target.lifecycle_events_enabled {
                events.push(CdpEvent::new(
                    CdpEventName::LifecycleEvent,
                    json!({
                        "frameId": target.frame_id,
                        "loaderId": target.loader_id,
                        "name": phase.as_str(),
                        "timestamp": ts,
                    }),
                    sid.clone(),
                ));
            }
        }
        if saw_load {
            events.push(CdpEvent::new(
                CdpEventName::LoadEventFired,
                json!({ "timestamp": ts }),
                sid,
            ));
        }
    }

    fn format_eval_result(
        &mut self,
        eval_res: snowkite_runtime::RuntimeResult<(JsValue, Option<u64>)>,
        return_by_value: bool,
    ) -> Value {
        match eval_res {
            Ok((val, object_id)) => {
                let result = RemoteObject::from_js_value(val, return_by_value, object_id);
                json!({ "result": result })
            }
            Err(err) => {
                let exc = RemoteObject::error(err.to_string());
                let details = ExceptionDetails {
                    exception_id: self.alloc_id(),
                    text: "Uncaught",
                    line_number: 0,
                    column_number: 0,
                    exception: exc.clone(),
                };
                json!({
                    "result": exc,
                    "exceptionDetails": details,
                })
            }
        }
    }
}

fn cdp_console_type(kind: &str) -> &str {
    match kind {
        "warn" => "warning",
        "group" => "startGroup",
        "groupEnd" => "endGroup",
        "log" | "debug" | "info" | "error" | "dir" | "table" | "trace" | "clear" | "count"
        | "assert" | "timeEnd" => kind,
        _ => "log",
    }
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};

    use snowkite_io::{HttpError, HttpRequest, HttpResponse};
    use snowkite_io_std::TokioClock;
    use snowkite_runtime::Browser;
    use snowkite_state_std::MemoryStateProvider;

    use super::*;
    use crate::protocol::{CdpOutgoing, CdpRequest};

    struct DummyTransport;

    impl HttpTransport for DummyTransport {
        type Future<'a>
            = Ready<Result<HttpResponse, HttpError>>
        where
            Self: 'a;

        fn send(&self, _request: HttpRequest) -> Self::Future<'_> {
            ready(Err(HttpError::new("unused")))
        }
    }

    #[tokio::test]
    async fn runtime_evaluate_emits_console_api_called_events() {
        let browser = Browser::new(MemoryStateProvider::new(), DummyTransport);
        let mut conn = CdpConnection::new(browser, TokioClock::new());

        let target_out = conn
            .handle_request(CdpRequest {
                id: 1,
                method: "Target.createTarget".into(),
                params: json!({ "url": "about:blank" }),
                session_id: None,
            })
            .await;
        let target_id = target_out
            .into_iter()
            .find_map(|o| match o {
                CdpOutgoing::Response(r) => r
                    .result
                    .and_then(|v| v["targetId"].as_str().map(str::to_owned)),
                _ => None,
            })
            .unwrap();

        let attach_out = conn
            .handle_request(CdpRequest {
                id: 2,
                method: "Target.attachToTarget".into(),
                params: json!({ "targetId": target_id, "flatten": true }),
                session_id: None,
            })
            .await;
        let session_id = attach_out
            .into_iter()
            .find_map(|o| match o {
                CdpOutgoing::Response(r) => r
                    .result
                    .and_then(|v| v["sessionId"].as_str().map(str::to_owned)),
                _ => None,
            })
            .unwrap();

        let _ = conn
            .handle_request(CdpRequest {
                id: 3,
                method: "Runtime.enable".into(),
                params: json!({}),
                session_id: Some(session_id.clone()),
            })
            .await;

        let eval_out = conn
            .handle_request(CdpRequest {
                id: 4,
                method: "Runtime.evaluate".into(),
                params: json!({
                    "expression": "console.debug('pw-tag'); console.warn('hi', 42);"
                }),
                session_id: Some(session_id),
            })
            .await;

        let console_events: Vec<CdpEvent> = eval_out
            .into_iter()
            .filter_map(|o| match o {
                CdpOutgoing::Event(ev) if ev.method == "Runtime.consoleAPICalled" => Some(ev),
                _ => None,
            })
            .collect();

        assert_eq!(console_events.len(), 2);
        assert_eq!(console_events[0].params["type"], "debug");
        assert_eq!(console_events[0].params["args"][0]["type"], "string");
        assert_eq!(console_events[0].params["args"][0]["value"], "pw-tag");
        assert!(console_events[0].params["timestamp"].as_f64().unwrap() > 0.0);

        assert_eq!(console_events[1].params["type"], "warning");
        assert_eq!(console_events[1].params["args"][0]["value"], "hi");
        assert_eq!(console_events[1].params["args"][1]["value"], 42);
    }

    #[tokio::test]
    async fn document_open_write_close_emits_console_and_lifecycle_events() {
        let browser = Browser::new(MemoryStateProvider::new(), DummyTransport);
        let mut conn = CdpConnection::new(browser, TokioClock::new());

        let target_out = conn
            .handle_request(CdpRequest {
                id: 1,
                method: "Target.createTarget".into(),
                params: json!({ "url": "about:blank" }),
                session_id: None,
            })
            .await;
        let target_id = target_out
            .into_iter()
            .find_map(|o| match o {
                CdpOutgoing::Response(r) => r
                    .result
                    .and_then(|v| v["targetId"].as_str().map(str::to_owned)),
                _ => None,
            })
            .unwrap();

        let attach_out = conn
            .handle_request(CdpRequest {
                id: 2,
                method: "Target.attachToTarget".into(),
                params: json!({ "targetId": target_id, "flatten": true }),
                session_id: None,
            })
            .await;
        let session_id = attach_out
            .into_iter()
            .find_map(|o| match o {
                CdpOutgoing::Response(r) => r
                    .result
                    .and_then(|v| v["sessionId"].as_str().map(str::to_owned)),
                _ => None,
            })
            .unwrap();

        for (id, method, params) in [
            (3, "Page.enable", json!({})),
            (
                4,
                "Page.setLifecycleEventsEnabled",
                json!({ "enabled": true }),
            ),
            (5, "Runtime.enable", json!({})),
        ] {
            let _ = conn
                .handle_request(CdpRequest {
                    id,
                    method: method.into(),
                    params,
                    session_id: Some(session_id.clone()),
                })
                .await;
        }

        let eval_out = conn
            .handle_request(CdpRequest {
                id: 6,
                method: "Runtime.evaluate".into(),
                params: json!({
                    "expression": r#"
                        document.open();
                        console.debug('pw-tag');
                        document.write('<!doctype html><html><body><div id="app">Loaded</div><script>window.__ran = 7;</script></body></html>');
                        document.close();
                    "#
                }),
                session_id: Some(session_id.clone()),
            })
            .await;

        let methods: Vec<String> = eval_out
            .iter()
            .filter_map(|o| match o {
                CdpOutgoing::Event(ev) => Some(ev.method.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            methods,
            vec![
                "Runtime.consoleAPICalled",
                "Page.lifecycleEvent",
                "Page.lifecycleEvent",
                "Page.loadEventFired",
            ]
        );

        let verify_out = conn
            .handle_request(CdpRequest {
                id: 7,
                method: "Runtime.evaluate".into(),
                params: json!({
                    "expression": "document.getElementById('app').textContent + ':' + window.__ran",
                    "returnByValue": true
                }),
                session_id: Some(session_id),
            })
            .await;
        let value = verify_out
            .into_iter()
            .find_map(|o| match o {
                CdpOutgoing::Response(r) => r
                    .result
                    .and_then(|v| v["result"]["value"].as_str().map(str::to_owned)),
                _ => None,
            })
            .unwrap();
        assert_eq!(value, "Loaded:7");
    }
}
