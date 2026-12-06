//! CDP `Network` domain handlers.

use serde_json::{json, Value};

use crate::protocol::CdpError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetworkMethod {
    Enable,
    Disable,
}

impl NetworkMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "enable" => Some(Self::Enable),
            "disable" => Some(Self::Disable),
            _ => None,
        }
    }
}

pub(crate) fn dispatch(method: NetworkMethod) -> Result<Value, CdpError> {
    match method {
        NetworkMethod::Enable | NetworkMethod::Disable => Ok(json!({})),
    }
}
