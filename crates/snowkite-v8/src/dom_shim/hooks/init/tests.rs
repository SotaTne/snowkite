use super::*;
use crate::dom_shim::hooks::test_support::test_hooks;
use crate::host_callbacks::test_host;
use crate::snapshot_gate::SnapshotKey;
use crate::{DomHandle, JsRuntime};

test_hooks! {
    setup_each {
        InitialPageState::for_url("https://example.test/")
    }

    fn decode_html(state: &mut InitialPageState) {
        let bytes = b"<meta charset=shift_jis><p id=result>\x82\xa0</p>";
        let (mut runtime, html) =
            JsRuntime::with_html_bytes(bytes.to_vec(), "text/html", state, test_host()).unwrap();

        assert!(html.contains("<p id=result>あ</p>"));
        assert_eq!(
            runtime
                .eval_to_string(
                    r#"[document.characterSet, document.querySelector('#result').textContent,
                         typeof globalThis.__snowkiteInitHooks].join('|')"#,
                )
                .unwrap(),
            "Shift_JIS|あ|undefined"
        );
    }

    fn initialize_page(state: &mut InitialPageState) {
        let dom = DomHandle::new("<title>Ready</title>", &state.page_url);
        let mut runtime = JsRuntime::with_dom_shim(dom, state, test_host()).unwrap();

        assert_eq!(runtime.eval_to_string("document.title").unwrap(), "Ready");
        assert!(runtime.hooks().drain_cookie_writes().unwrap().is_empty());
    }
}

fn with_registered_hooks(source: &str) -> V8Context {
    let mut context = V8Context::new(v8::CreateParams::default(), SnapshotKey::Default);
    context
        .with_scope(|scope| {
            let source = v8::String::new(scope, source).unwrap();
            let script = v8::Script::compile(scope, source, None).unwrap();
            script.run(scope).unwrap();
            Ok(())
        })
        .unwrap();
    context
}

#[test]
fn rejects_invalid_init_hooks_when_taking_the_contract() {
    let mut context = with_registered_hooks(
        "globalThis.__snowkiteInitHooks = { decodeHtml() {}, initializePage: null };",
    );
    let error = take_init_hooks(&mut context).err().unwrap();
    assert!(error
        .to_string()
        .contains("InitHooks.initializePage must be a function"));
}

#[test]
fn detaches_init_hooks_before_use_and_checks_the_returned_page_hooks() {
    let mut context = with_registered_hooks(
        r#"globalThis.__snowkiteInitHooks = {
            decodeHtml() {
                return { html: typeof globalThis.__snowkiteInitHooks, charset: "UTF-8" };
            },
            initializePage() {
                return {
                    page: { drainCookieWrites() {}, setCookieString() {}, drainStorageOps() {},
                    drainLifecycleEvents() {}, staticIframeUrls() {}, installIframeContent() {} },
                    tasks: { invokeTimer: null, resolveFetch() {}, rejectFetch() {} },
                };
            },
        };"#,
    );
    let hooks = take_init_hooks(&mut context).unwrap();
    let core = context.with_context(|scope| {
        let core = v8::Object::new(scope);
        v8::Global::new(scope, core)
    });
    assert_eq!(
        hooks
            .decode_html(&mut context, &core, Vec::new(), "")
            .unwrap()
            .html,
        "undefined"
    );
    let error = hooks
        .initialize_page(
            &mut context,
            &core,
            PageInitState {
                state: &InitialPageState::default(),
                character_set: "UTF-8",
            },
        )
        .err()
        .unwrap();
    assert!(error
        .to_string()
        .contains("TaskHooks.invokeTimer must be a function"));
}
