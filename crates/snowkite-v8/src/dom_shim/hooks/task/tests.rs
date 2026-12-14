use crate::dom_shim::hooks::test_support::test_hooks;
use crate::host_callbacks::test_host;
use crate::{DomHandle, InitialPageState, PageRuntime};

test_hooks! {
    setup_each {
        let state = InitialPageState::for_url("https://example.test/");
        let dom = DomHandle::new("", &state.page_url);
        PageRuntime::with_dom_shim(dom, &state, test_host()).unwrap()
    }

    fn invoke_timer(runtime: &mut PageRuntime) {
        let id = runtime
            .eval_to_string("setTimeout(() => { globalThis.timerResult = 'fired'; }, 0)")
            .unwrap()
            .parse()
            .unwrap();
        runtime.task_hooks().invoke_timer(id, false).unwrap();
        assert_eq!(runtime.eval_to_string("timerResult").unwrap(), "fired");
    }

    fn resolve_fetch(runtime: &mut PageRuntime) {
        runtime
            .eval_to_string("fetch('/hook').then(r => r.text()).then(body => { globalThis.fetchBody = body; }); void 0")
            .unwrap();
        // The test host assigns request ID zero to this page's only fetch.
        runtime
            .task_hooks()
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

    fn reject_fetch(runtime: &mut PageRuntime) {
        runtime
            .eval_to_string(
                "fetch('/hook').catch(error => { globalThis.fetchError = error.message; }); void 0",
            )
            .unwrap();
        runtime.task_hooks().reject_fetch(0, "offline").unwrap();
        assert_eq!(runtime.eval_to_string("fetchError").unwrap(), "offline");
    }
}
