//! CDP `Browser` domain handlers.

use serde_json::{json, Value};

use crate::protocol::CdpError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowserMethod {
    GetVersion,
    SetDownloadBehavior,
}

impl BrowserMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "getVersion" => Some(Self::GetVersion),
            "setDownloadBehavior" => Some(Self::SetDownloadBehavior),
            _ => None,
        }
    }
}

pub(crate) fn dispatch(method: BrowserMethod) -> Result<Value, CdpError> {
    match method {
        BrowserMethod::GetVersion => Ok(json!({
            "protocolVersion": "1.3",
            "product": "Snowkite/0.1",
            "revision": "snowkite",
            "userAgent": "Snowkite/0.1",
            "jsVersion": "V8",
        })),
        BrowserMethod::SetDownloadBehavior => Ok(json!({})),
    }
}
