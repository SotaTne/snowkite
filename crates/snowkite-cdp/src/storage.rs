//! CDP `Storage` domain (`Storage.clearDataForOrigin`, `Storage.clearCookies`).

use serde::Deserialize;
use serde_json::{json, Value};
use snowkite_io::{Clock, HttpTransport};
use snowkite_state::{StateProvider, StorageKind};

use crate::connection::CdpConnection;
use crate::protocol::{parse_params, CdpError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageMethod {
    ClearDataForOrigin,
    ClearCookies,
}

impl StorageMethod {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "clearDataForOrigin" => Some(Self::ClearDataForOrigin),
            "clearCookies" => Some(Self::ClearCookies),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearDataForOriginParams {
    origin: String,
    storage_types: String,
}

impl<S: StateProvider, T: HttpTransport, C: Clock> CdpConnection<S, T, C> {
    pub(crate) fn dispatch_storage(
        &mut self,
        method: StorageMethod,
        params: Value,
    ) -> Result<Value, CdpError> {
        match method {
            StorageMethod::ClearDataForOrigin => self.cmd_storage_clear_data_for_origin(params),
            StorageMethod::ClearCookies => self.cmd_storage_clear_cookies(),
        }
    }

    fn cmd_storage_clear_data_for_origin(&mut self, params: Value) -> Result<Value, CdpError> {
        let p: ClearDataForOriginParams = parse_params(params)?;
        let types: Vec<&str> = p.storage_types.split(',').map(str::trim).collect();
        let all = types.contains(&"all");

        if all || types.contains(&"local_storage") {
            self.browser
                .state_mut()
                .storage_mut()
                .clear(StorageKind::Local, &p.origin)
                .map_err(|e| CdpError::server(e.to_string()))?;
        }
        if all || types.contains(&"session_storage") {
            self.browser
                .state_mut()
                .storage_mut()
                .clear(StorageKind::Session, &p.origin)
                .map_err(|e| CdpError::server(e.to_string()))?;
        }
        if all || types.contains(&"cookies") {
            self.browser
                .state_mut()
                .cookies_mut()
                .clear_cookies()
                .map_err(|e| CdpError::server(e.to_string()))?;
        }

        Ok(json!({}))
    }

    fn cmd_storage_clear_cookies(&mut self) -> Result<Value, CdpError> {
        self.browser
            .state_mut()
            .cookies_mut()
            .clear_cookies()
            .map_err(|e| CdpError::server(e.to_string()))?;
        Ok(json!({}))
    }
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};

    use serde_json::json;
    use snowkite_io::{HttpError, HttpRequest, HttpResponse, HttpTransport, StatusCode};
    use snowkite_io_std::TokioClock;
    use snowkite_runtime::Browser;
    use snowkite_state::{Cookie, StateProvider, StorageKind};
    use snowkite_state_std::MemoryStateProvider;

    use crate::connection::CdpConnection;
    use crate::protocol::{CdpOutgoing, CdpRequest};

    struct DummyTransport;

    impl HttpTransport for DummyTransport {
        type Future<'a>
            = Ready<Result<HttpResponse, HttpError>>
        where
            Self: 'a;

        fn send(&self, _request: HttpRequest) -> Self::Future<'_> {
            ready(Ok(HttpResponse {
                status: StatusCode::OK,
                headers: Vec::new(),
                set_cookies: Vec::new(),
                location: None,
                body: b"ok".to_vec(),
            }))
        }
    }

    #[tokio::test]
    async fn storage_clear_data_for_origin_and_clear_cookies() {
        let mut state = MemoryStateProvider::new();
        state
            .storage_mut()
            .set_item(StorageKind::Local, "https://a.test", "k", "v")
            .unwrap();
        state
            .storage_mut()
            .set_item(StorageKind::Local, "https://b.test", "keep", "1")
            .unwrap();
        state
            .cookies_mut()
            .set_cookie(Cookie {
                name: "sid".to_string(),
                value: "abc".to_string(),
                domain: "a.test".to_string(),
                path: "/".to_string(),
                secure: false,
                http_only: false,
                host_only: true,
                same_site: None,
                expires_at_ms: None,
            })
            .unwrap();

        let browser = Browser::new(state, DummyTransport);
        let mut conn = CdpConnection::new(browser, TokioClock::new());

        let out = conn
            .handle_request(CdpRequest {
                id: 1,
                method: "Storage.clearDataForOrigin".to_string(),
                params: json!({
                    "origin": "https://a.test",
                    "storageTypes": "local_storage"
                }),
                session_id: None,
            })
            .await;
        assert!(matches!(out.last(), Some(CdpOutgoing::Response(r)) if r.error.is_none()));

        assert_eq!(
            conn.browser
                .state()
                .storage()
                .get_item(StorageKind::Local, "https://a.test", "k")
                .unwrap(),
            None
        );
        assert_eq!(
            conn.browser
                .state()
                .storage()
                .get_item(StorageKind::Local, "https://b.test", "keep")
                .unwrap()
                .as_deref(),
            Some("1")
        );

        let out = conn
            .handle_request(CdpRequest {
                id: 2,
                method: "Storage.clearCookies".to_string(),
                params: json!({}),
                session_id: None,
            })
            .await;
        assert!(matches!(out.last(), Some(CdpOutgoing::Response(r)) if r.error.is_none()));
        assert!(conn
            .browser
            .state()
            .cookies()
            .get_all_cookies()
            .unwrap()
            .is_empty());
    }
}
