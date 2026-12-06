//! CDP `Log` domain handlers.

use serde_json::{json, Value};

use crate::protocol::CdpError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogMethod {
    Enable,
    Disable,
}

impl LogMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            _ => None,
        }
    }
}

pub(crate) fn dispatch(method: LogMethod) -> Result<Value, CdpError> {
    match method {
        LogMethod::Enable | LogMethod::Disable => Ok(json!({})),
    }
}
