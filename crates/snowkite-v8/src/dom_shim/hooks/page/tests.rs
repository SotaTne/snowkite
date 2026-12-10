use snowkite_state::StorageKind;

use crate::dom_shim::hooks::test_support::test_hooks;
use crate::dom_shim::{InitialPageState, JsStorageOp, PageLifecycleEvent};
use crate::host_callbacks::test_host;
use crate::{DomHandle, JsRuntime};

fn new_runtime() -> JsRuntime {
    let state = InitialPageState::for_url("https://example.test/");
    let dom = DomHandle::new("<p>Ready</p>", &state.page_url);
    JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap()
}

test_hooks! {
    setup_each {
        new_runtime()
    }

    fn drain_cookie_writes(runtime: &mut JsRuntime) {
        runtime
            .eval_to_string("document.cookie = 'hook=1'")
            .unwrap();
        let writes = runtime.hooks().unwrap().drain_cookie_writes().unwrap();
        assert_eq!(writes, ["hook=1"]);
    }

    fn set_cookie_string(runtime: &mut JsRuntime) {
        runtime
            .hooks()
            .unwrap()
            .set_cookie_string("hook=2")
            .unwrap();
        assert_eq!(runtime.eval_to_string("document.cookie").unwrap(), "hook=2");
    }

    fn drain_storage_ops(runtime: &mut JsRuntime) {
        runtime
            .eval_to_string("localStorage.setItem('hook', '3')")
            .unwrap();
        let operations = runtime.hooks().unwrap().drain_storage_ops().unwrap();
        assert_eq!(
            operations,
            [JsStorageOp::Set {
                kind: StorageKind::Local,
                key: "hook".into(),
                value: "3".into(),
            }]
        );
    }

    fn drain_lifecycle_events(runtime: &mut JsRuntime) {
        runtime
            .eval_to_string("document.open(); document.write('<p>Written</p>'); document.close()")
            .unwrap();
        let events = runtime.hooks().unwrap().drain_lifecycle_events().unwrap();
        assert_eq!(
            events,
            [
                PageLifecycleEvent::DomContentLoaded,
                PageLifecycleEvent::Load
            ]
        );
    }

    fn invoke_timer(runtime: &mut JsRuntime) {
        let id = runtime
            .eval_to_string("setTimeout(() => { globalThis.timerResult = 'fired'; }, 0)")
            .unwrap()
            .parse()
            .unwrap();
        runtime.hooks().unwrap().invoke_timer(id, false).unwrap();
        assert_eq!(runtime.eval_to_string("timerResult").unwrap(), "fired");
    }

    fn resolve_fetch(runtime: &mut JsRuntime) {
        runtime
            .eval_to_string("fetch('/hook').then(r => r.text()).then(body => { globalThis.fetchBody = body; }); void 0")
            .unwrap();
        // The test host assigns request ID zero to this page's only fetch.
        runtime
            .hooks()
            .unwrap()
            .resolve_fetch(
                0,
                200,
                "OK",
                "https://example.test/hook",
                &[],
                b"ready".to_vec(),
            )
            .unwrap();
        assert_eq!(runtime.eval_to_string("fetchBody").unwrap(), "ready");
    }

    fn reject_fetch(runtime: &mut JsRuntime) {
        runtime
            .eval_to_string(
                "fetch('/hook').catch(error => { globalThis.fetchError = error.message; }); void 0",
            )
            .unwrap();
        runtime.hooks().unwrap().reject_fetch(0, "offline").unwrap();
        assert_eq!(runtime.eval_to_string("fetchError").unwrap(), "offline");
    }
}
