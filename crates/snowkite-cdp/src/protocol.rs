//! Chrome DevTools Protocol (CDP) JSON-RPC wire types.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PARSE_ERROR: i64 = -32700;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const SERVER_ERROR: i64 = -32000;

/// Deserialize typed CDP command parameters, returning `-32602` on schema mismatch.
pub(crate) fn parse_params<T: DeserializeOwned>(params: Value) -> Result<T, CdpError> {
    serde_json::from_value(params)
        .map_err(|err| CdpError::invalid_params(format!("invalid params: {err}")))
}

/// Incoming CDP command from a client (e.g. Playwright, Puppeteer, DevTools).
#[derive(Debug, Clone, Deserialize)]
pub struct CdpRequest {
    pub id: u64,
    pub method: String,
    #[serde(default = "default_params")]
    pub params: Value,
    #[serde(default, rename = "sessionId")]
    pub session_id: Option<String>,
}

fn default_params() -> Value {
    Value::Object(serde_json::Map::new())
}

/// CDP JSON-RPC error payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
}

impl CdpError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("'{method}' wasn't found"))
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    pub fn server(message: impl Into<String>) -> Self {
        Self::new(SERVER_ERROR, message)
    }
}

/// Outgoing CDP response matching a [`CdpRequest::id`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CdpResponse {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none", rename = "sessionId")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CdpError>,
}

impl CdpResponse {
    pub fn ok(id: u64, session_id: Option<String>, result: Value) -> Self {
        Self {
            id,
            session_id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, session_id: Option<String>, error: CdpError) -> Self {
        Self {
            id,
            session_id,
            result: None,
            error: Some(error),
        }
    }
}

/// Typed CDP event names emitted by Snowkite (prevents raw string typos).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CdpEventName {
    TargetCreated,
    TargetDestroyed,
    AttachedToTarget,
    DetachedFromTarget,
    FrameNavigated,
    LoadEventFired,
    LifecycleEvent,
    ExecutionContextCreated,
    ExecutionContextDestroyed,
    ConsoleApiCalled,
}

impl CdpEventName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetCreated => "Target.targetCreated",
            Self::TargetDestroyed => "Target.targetDestroyed",
            Self::AttachedToTarget => "Target.attachedToTarget",
            Self::DetachedFromTarget => "Target.detachedFromTarget",
            Self::FrameNavigated => "Page.frameNavigated",
            Self::LoadEventFired => "Page.loadEventFired",
            Self::LifecycleEvent => "Page.lifecycleEvent",
            Self::ExecutionContextCreated => "Runtime.executionContextCreated",
            Self::ExecutionContextDestroyed => "Runtime.executionContextDestroyed",
            Self::ConsoleApiCalled => "Runtime.consoleAPICalled",
        }
    }
}

/// Unsolicited CDP event emitted to the client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    #[serde(skip_serializing_if = "Option::is_none", rename = "sessionId")]
    pub session_id: Option<String>,
}

impl CdpEvent {
    pub fn new(event: CdpEventName, params: Value, session_id: Option<String>) -> Self {
        Self {
            method: event.as_str().to_owned(),
            params,
            session_id,
        }
    }
}

/// Any outgoing CDP frame produced while handling a client command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CdpOutgoing {
    Response(CdpResponse),
    Event(CdpEvent),
}

impl CdpOutgoing {
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).expect("CDP message serialization cannot fail")
    }
}
