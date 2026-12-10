use snowkite_state::StorageKind;

use crate::dom_shim::{InitialPageState, JsStorageOp, PageLifecycleEvent};
use crate::host_callbacks::test_host;
use crate::{DomHandle, JsRuntime};

pub(super) type HookTest = (&'static str, fn(&mut JsRuntime));

#[test]
fn snapshot_page_hooks_are_callable_after_initialization() {
    let state = InitialPageState::for_url("https://example.test/");

    for &(name, check) in super::ALL {
        let dom = DomHandle::new("<p>Ready</p>", &state.page_url);
        let mut runtime = JsRuntime::with_dom_shim(dom, &state, test_host())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        check(&mut runtime);
    }
}

pub(super) fn drain_cookie_writes(runtime: &mut JsRuntime) {
    runtime
        .eval_to_string("document.cookie = 'hook=1'")
        .unwrap();
    let writes = runtime.hooks().unwrap().drain_cookie_writes().unwrap();
    assert_eq!(writes, ["hook=1"]);
}

pub(super) fn set_cookie_string(runtime: &mut JsRuntime) {
    runtime
        .hooks()
        .unwrap()
        .set_cookie_string("hook=2")
        .unwrap();
    assert_eq!(runtime.eval_to_string("document.cookie").unwrap(), "hook=2");
}

pub(super) fn drain_storage_ops(runtime: &mut JsRuntime) {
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

pub(super) fn drain_lifecycle_events(runtime: &mut JsRuntime) {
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

pub(super) fn invoke_timer(runtime: &mut JsRuntime) {
    let id = runtime
        .eval_to_string("setTimeout(() => { globalThis.timerResult = 'fired'; }, 0)")
        .unwrap()
        .parse()
        .unwrap();
    runtime.hooks().unwrap().invoke_timer(id, false).unwrap();
    assert_eq!(runtime.eval_to_string("timerResult").unwrap(), "fired");
}

pub(super) fn resolve_fetch(runtime: &mut JsRuntime) {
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

pub(super) fn reject_fetch(runtime: &mut JsRuntime) {
    runtime
        .eval_to_string(
            "fetch('/hook').catch(error => { globalThis.fetchError = error.message; }); void 0",
        )
        .unwrap();
    runtime.hooks().unwrap().reject_fetch(0, "offline").unwrap();
    assert_eq!(runtime.eval_to_string("fetchError").unwrap(), "offline");
}
