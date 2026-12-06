//! CDP `Emulation` domain handlers.

use serde_json::{json, Value};

use crate::protocol::CdpError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum EmulationMethod {
    SetFocusEmulationEnabled,
    SetEmulatedMedia,
    SetDeviceMetricsOverride,
}

impl EmulationMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "setFocusEmulationEnabled" => Some(Self::SetFocusEmulationEnabled),
            "setEmulatedMedia" => Some(Self::SetEmulatedMedia),
            "setDeviceMetricsOverride" => Some(Self::SetDeviceMetricsOverride),
            _ => None,
        }
    }
}

pub(crate) fn dispatch(method: EmulationMethod) -> Result<Value, CdpError> {
    match method {
        EmulationMethod::SetFocusEmulationEnabled
        | EmulationMethod::SetEmulatedMedia
        | EmulationMethod::SetDeviceMetricsOverride => Ok(json!({})),
    }
}
