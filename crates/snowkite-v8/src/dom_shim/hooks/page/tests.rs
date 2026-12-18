use snowkite_state::StorageKind;

use crate::dom_shim::hooks::test_support::test_hooks;
use crate::dom_shim::{InitialPageState, JsStorageOp, PageLifecycleEvent};
use crate::host_callbacks::test_host;
use crate::{DomHandle, PageRuntime};

fn new_runtime() -> PageRuntime {
    let state = InitialPageState::for_url("https://example.test/");
    let dom = DomHandle::new(
        "<p>Ready</p><iframe id='frame' src='child.html'></iframe>",
        &state.page_url,
    );
    PageRuntime::with_dom_shim(dom, &state, test_host()).unwrap()
}

test_hooks! {
    setup_each {
        new_runtime()
    }

    fn drain_cookie_writes(runtime: &mut PageRuntime) {
        runtime
            .eval_to_string("document.cookie = 'hook=1'")
            .unwrap();
        let writes = runtime.hooks().drain_cookie_writes().unwrap();
        assert_eq!(writes, ["hook=1"]);
    }

    fn set_cookie_string(runtime: &mut PageRuntime) {
        runtime
            .hooks()
            .set_cookie_string("hook=2")
            .unwrap();
        assert_eq!(runtime.eval_to_string("document.cookie").unwrap(), "hook=2");
    }

    fn drain_storage_ops(runtime: &mut PageRuntime) {
        runtime
            .eval_to_string("localStorage.setItem('hook', '3')")
            .unwrap();
        let operations = runtime.hooks().drain_storage_ops().unwrap();
        assert_eq!(
            operations,
            [JsStorageOp::Set {
                kind: StorageKind::Local,
                key: "hook".into(),
                value: "3".into(),
            }]
        );
    }

    fn drain_lifecycle_events(runtime: &mut PageRuntime) {
        runtime
            .eval_to_string("document.open(); document.write('<p>Written</p>'); document.close()")
            .unwrap();
        let events = runtime.hooks().drain_lifecycle_events().unwrap();
        assert_eq!(
            events,
            [
                PageLifecycleEvent::DomContentLoaded,
                PageLifecycleEvent::Load
            ]
        );
    }

    fn static_iframe_urls(runtime: &mut PageRuntime) {
        let urls = runtime.hooks().static_iframe_urls().unwrap();
        assert_eq!(urls, ["https://example.test/child.html"]);
        runtime
            .eval_to_string("document.getElementById('frame').remove()")
            .unwrap();
        assert_eq!(runtime.hooks().static_iframe_urls().unwrap(), [""]);
    }

    fn install_iframe_content(runtime: &mut PageRuntime) {
        runtime
            .eval_to_string(
                "const frame = document.getElementById('frame'); \
                 frame.addEventListener('load', () => { globalThis.result = \
                    frame.contentDocument.body.textContent + '|' + frame.contentDocument.characterSet; });",
            )
            .unwrap();
        runtime
            .hooks()
            .install_iframe_content(
                0,
                "https://example.test/child.html",
                "text/html; charset=shift_jis",
                b"<body>\x82\xa0</body>".to_vec(),
            )
            .unwrap();
        assert_eq!(runtime.eval_to_string("result").unwrap(), "あ|Shift_JIS");
    }

}
