//! Unit and integration tests for `snowkite-v8`.

use crate::{create_js_snapshot, DomHandle, JsRuntime};

#[test]
fn eval_basic_js() {
    let dom = DomHandle::new("<html><body>hello</body></html>", "https://example.com/");
    let mut rt = JsRuntime::new(dom);
    assert_eq!(rt.eval_to_string("1 + 2").unwrap(), "3");
}

#[test]
fn bridge_reads_and_mutates_kitesurf_dom() {
    let dom = DomHandle::new(
        "<html><head><title>Snowkite</title></head><body><div id=\"app\">Hello</div></body></html>",
        "https://example.com/",
    );
    let mut rt = JsRuntime::new(dom);

    assert_eq!(rt.eval_to_string("__ksCore.title()").unwrap(), "Snowkite");
    assert_eq!(
        rt.eval_to_string("__ksCore.baseUrl()").unwrap(),
        "https://example.com/"
    );

    let html = rt
        .eval_to_string(
            r#"
            const app = __ksCore.getElementById("app");
            __ksCore.setAttribute(app, "data-ready", "true");
            const span = __ksCore.createElement("span");
            const txt = __ksCore.createTextNode(" World");
            __ksCore.appendChildNode(span, txt);
            __ksCore.appendChildNode(app, span);
            __ksCore.outerHtml(app);
            "#,
        )
        .unwrap();

    assert_eq!(
        html,
        r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
    );

    // Verify the mutation is reflected directly in Rust's DomHandle.
    let app_id = rt.dom().get_element_by_id("app");
    assert!(app_id >= 0);
    assert_eq!(
        rt.dom().outer_html(app_id as u32),
        r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
    );
}

#[test]
fn eval_syntax_error_returns_err() {
    let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
    let mut rt = JsRuntime::new(dom);
    let err = rt.eval_to_string("function (").unwrap_err();
    assert!(
        err.message.contains("SyntaxError"),
        "unexpected error: {err}"
    );
}

#[test]
fn eval_runtime_exception_recovers_cleanly() {
    let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
    let mut rt = JsRuntime::new(dom);
    let err = rt
        .eval_to_string("throw new TypeError('boom')")
        .unwrap_err();
    assert!(
        err.message.contains("TypeError: boom"),
        "unexpected error: {err}"
    );
    // Isolate remains usable after an uncaught JS exception.
    assert_eq!(rt.eval_to_string("1 + 1").unwrap(), "2");
}

#[test]
fn eval_runtime_exception_captures_stack_trace() {
    let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
    let mut rt = JsRuntime::new(dom);
    let err = rt
        .eval_to_string(
            r#"
            function innerBoom() { throw new Error("nested boom"); }
            function outerCaller() { innerBoom(); }
            outerCaller();
            "#,
        )
        .unwrap_err();
    assert!(
        err.message.contains("Error: nested boom"),
        "unexpected message: {}",
        err.message
    );
    let stack = err.stack.expect("expected stack trace to be captured");
    assert!(
        stack.contains("innerBoom") && stack.contains("outerCaller"),
        "expected function names in stack trace, got:\n{stack}"
    );
}

#[test]
fn unhandled_promise_rejection_is_recorded() {
    let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
    let mut rt = JsRuntime::new(dom);

    rt.eval_to_string("Promise.reject(new Error('async boom')); 'ok'")
        .unwrap();

    let rejections = rt.take_unhandled_rejections();
    assert_eq!(rejections.len(), 1);
    assert!(
        rejections[0].contains("Error: async boom"),
        "unexpected rejection: {:?}",
        rejections
    );
    assert!(rt.take_unhandled_rejections().is_empty());
}

#[test]
fn handled_promise_rejection_is_not_recorded() {
    let dom = DomHandle::new("<html><body></body></html>", "https://example.com/");
    let mut rt = JsRuntime::new(dom);

    rt.eval_to_string("Promise.reject(new Error('caught')).catch(() => {}); 'ok'")
        .unwrap();

    assert!(rt.take_unhandled_rejections().is_empty());
}

#[test]
fn isolates_are_stateless_and_isolated() {
    // Sequential sessions on the same thread: drop rt_a before creating rt_b.
    {
        let mut rt_a = JsRuntime::new(DomHandle::new("<p>A</p>", "https://a.example/"));
        rt_a.eval_to_string("globalThis.shared = 42").unwrap();
        assert_eq!(rt_a.eval_to_string("globalThis.shared").unwrap(), "42");
        assert_eq!(
            rt_a.eval_to_string("__ksCore.baseUrl()").unwrap(),
            "https://a.example/"
        );
    }
    {
        let mut rt_b = JsRuntime::new(DomHandle::new("<p>B</p>", "https://b.example/"));
        assert_eq!(
            rt_b.eval_to_string("typeof globalThis.shared").unwrap(),
            "undefined"
        );
        assert_eq!(
            rt_b.eval_to_string("__ksCore.baseUrl()").unwrap(),
            "https://b.example/"
        );
    }

    // Concurrent sessions on separate threads.
    let t1 = std::thread::spawn(|| {
        let mut rt = JsRuntime::new(DomHandle::new("<p>T1</p>", "https://t1.example/"));
        rt.eval_to_string("globalThis.tag = 't1'; __ksCore.baseUrl() + '|' + globalThis.tag")
            .unwrap()
    });
    let t2 = std::thread::spawn(|| {
        let mut rt = JsRuntime::new(DomHandle::new("<p>T2</p>", "https://t2.example/"));
        rt.eval_to_string("typeof globalThis.tag + '|' + __ksCore.baseUrl()")
            .unwrap()
    });
    assert_eq!(t1.join().unwrap(), "https://t1.example/|t1");
    assert_eq!(t2.join().unwrap(), "undefined|https://t2.example/");
}

#[test]
fn bridge_remove_and_text_methods() {
    let dom = DomHandle::new(
        r#"<div id="box" data-tmp="1"><p id="child">old</p></div>"#,
        "https://example.com/",
    );
    let mut rt = JsRuntime::new(dom);

    let inner = rt
        .eval_to_string(
            r#"
            const box = __ksCore.getElementById("box");
            const child = __ksCore.getElementById("child");
            __ksCore.removeAttribute(box, "data-tmp");
            __ksCore.setNodeText(child, "updated");
            const beforeRemove = __ksCore.innerHtml(box);
            __ksCore.removeNode(child);
            beforeRemove + "|" + __ksCore.outerHtml(box);
            "#,
        )
        .unwrap();

    assert_eq!(inner, r#"<p id="child">updated</p>|<div id="box"></div>"#);
}

#[test]
fn startup_snapshot_boots_pure_js_and_binds_dom_bridge() {
    let snapshot = create_js_snapshot(
        r#"
        globalThis.buildMiniDoc = function buildMiniDoc(core) {
            return {
                summary() {
                    return core.title() + "@" + core.baseUrl();
                },
            };
        };
        "#,
    )
    .expect("snapshot creation should succeed");
    assert!(!snapshot.is_empty());

    {
        let dom = DomHandle::new(
            "<html><head><title>SnapA</title></head><body></body></html>",
            "https://snap-a.example/",
        );
        let mut rt = JsRuntime::from_snapshot(dom, snapshot.clone());
        let out = rt
            .eval_to_string("globalThis.buildMiniDoc(__ksCore).summary()")
            .unwrap();
        assert_eq!(out, "SnapA@https://snap-a.example/");
    }
    {
        let dom = DomHandle::new(
            "<html><head><title>SnapB</title></head><body></body></html>",
            "https://snap-b.example/",
        );
        let mut rt = JsRuntime::from_snapshot(dom, snapshot);
        let out = rt
            .eval_to_string("globalThis.buildMiniDoc(__ksCore).summary()")
            .unwrap();
        assert_eq!(out, "SnapB@https://snap-b.example/");
    }
}

#[test]
fn create_js_snapshot_syntax_error_returns_err() {
    let err = create_js_snapshot("const broken = ;").unwrap_err();
    assert!(
        err.message.contains("SyntaxError"),
        "unexpected error: {err}"
    );
}

#[test]
fn dom_shim_snapshot_runs_real_browser_dom_apis() {
    let bundle_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../js/dom-shim-bundle/dist/dom-shim.bundle.js");
    let bundle_js = std::fs::read_to_string(&bundle_path).unwrap_or_else(|e| {
        panic!(
            "missing dom-shim bundle at {} ({e}); run `pnpm --dir js/dom-shim-bundle run build`",
            bundle_path.display()
        )
    });

    let snapshot = create_js_snapshot(&bundle_js).expect("dom-shim snapshot should succeed");
    let dom = DomHandle::new(
        r#"<!doctype html><html><head><title>Snowkite DOM</title></head><body><div id="app" class="root"><p class="item">One</p></div></body></html>"#,
        "https://snowkite.example/demo",
    );

    let mut rt = JsRuntime::with_dom_shim(dom, snapshot).expect("with_dom_shim should succeed");

    // Internal bootstrap hooks must not leak to page scripts.
    assert_eq!(
        rt.eval_to_string(
            "typeof globalThis.__ksCore + '|' + typeof globalThis.__snowkiteBootstrapDom"
        )
        .unwrap(),
        "undefined|undefined"
    );

    // Standard DOM reads, queries, mutations, events, and MutationObserver.
    let summary = rt
        .eval_to_string(
            r##"
            const app = document.querySelector("#app");
            let observed = 0;
            const mo = new MutationObserver((records) => {
                observed += records.length;
            });
            mo.observe(app, { childList: true, attributes: true });

            const btn = document.createElement("button");
            btn.setAttribute("id", "go");
            btn.textContent = "Click me";
            let clicks = 0;
            btn.addEventListener("click", () => { clicks += 1; });
            app.appendChild(btn);
            btn.dispatchEvent(new Event("click"));

            const records = mo.takeRecords();
            observed += records.length;
            mo.disconnect();

            [
                document.title,
                document.querySelectorAll("#app > *").length,
                document.getElementById("go").textContent,
                clicks,
                observed > 0,
            ].join("|");
            "##,
        )
        .unwrap();

    assert_eq!(summary, "Snowkite DOM|2|Click me|1|true");

    // Verify mutations made via standard DOM APIs are reflected in Rust's DomHandle.
    let go_id = rt.dom().get_element_by_id("go");
    assert!(go_id >= 0);
    assert_eq!(
        rt.dom().outer_html(go_id as u32),
        r#"<button id="go">Click me</button>"#
    );
}
