//! CDP `Runtime` domain handlers.
//!
//! Converts typed [`snowkite_runtime::JsValue`] values directly from V8 into
//! typed CDP [`RemoteObject`] / [`ExceptionDetails`] structs with zero raw JS
//! wrapper strings.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use snowkite_io::{Clock, HttpTransport};
use snowkite_runtime::JsValue;
use snowkite_state::StateProvider;

use crate::connection::CdpConnection;
use crate::protocol::{parse_params, CdpError, CdpEvent, CdpEventName};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuntimeMethod {
    Enable,
    Disable,
    Evaluate,
}

impl RuntimeMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            "evaluate" => Some(Self::Evaluate),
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
}

impl RemoteObject {
    fn error(description: String) -> Self {
        Self {
            kind: "object",
            subtype: Some("error"),
            value: None,
            unserializable_value: None,
            description: Some(description),
        }
    }

    fn from_js_value(value: JsValue, return_by_value: bool) -> Self {
        match value {
            JsValue::Undefined => Self {
                kind: "undefined",
                subtype: None,
                value: None,
                unserializable_value: None,
                description: None,
            },
            JsValue::Null => Self {
                kind: "object",
                subtype: Some("null"),
                value: Some(Value::Null),
                unserializable_value: None,
                description: None,
            },
            JsValue::Bool(b) => Self {
                kind: "boolean",
                subtype: None,
                value: Some(Value::Bool(b)),
                unserializable_value: None,
                description: None,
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
                    }
                } else {
                    Self {
                        kind: "number",
                        subtype: None,
                        value: Some(json!(n)),
                        unserializable_value: None,
                        description: None,
                    }
                }
            }
            JsValue::String(s) => Self {
                kind: "string",
                subtype: None,
                value: Some(Value::String(s)),
                unserializable_value: None,
                description: None,
            },
            JsValue::Function { description } => Self::described("function", description),
            JsValue::Symbol { description } => Self::described("symbol", description),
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
                            };
                        }
                    }
                }
                Self::described("object", description)
            }
        }
    }

    fn described(kind: &'static str, description: String) -> Self {
        Self {
            kind,
            subtype: None,
            value: None,
            unserializable_value: None,
            description: Some(description),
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
                self.cmd_runtime_evaluate(session_id, &p)
            }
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
    ) -> Result<Value, CdpError> {
        let idx = self.resolve_target_idx(session_id)?;
        let page = self.targets[idx]
            .page
            .as_mut()
            .ok_or_else(|| CdpError::server("target has no active page"))?;

        let eval_res = page.eval(&params.expression);
        let _ = page.sync_state(self.browser.state_mut());

        match eval_res {
            Ok(val) => {
                let result = RemoteObject::from_js_value(val, params.return_by_value);
                Ok(json!({ "result": result }))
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
                Ok(json!({
                    "result": exc,
                    "exceptionDetails": details,
                }))
            }
        }
    }
}
