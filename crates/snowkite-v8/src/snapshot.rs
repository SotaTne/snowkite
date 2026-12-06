//! V8 Startup Snapshot embedding and creation (`DOM_SHIM_SNAPSHOT`, `create_js_snapshot`).

use crate::error::{extract_exception, EvalError};
use crate::isolate::init_v8;
use crate::snapshot_gate::acquire_creator;

/// Pre-baked V8 Startup Snapshot for Kitesurf's `dom-shim` bundle, generated at
/// build time by `build.rs` (zero runtime `SnapshotCreator` overhead).
pub static DOM_SHIM_SNAPSHOT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/dom_shim.snapshot.bin"));

/// Compile and execute a pure-JavaScript bootstrap bundle into a V8 Startup
/// Snapshot blob.
///
/// Intended primarily for build-time snapshot generation (e.g. from a downstream
/// `build.rs`, embedded via `include_bytes!`). For Kitesurf's `dom-shim`, use
/// the pre-baked [`DOM_SHIM_SNAPSHOT`] via [`crate::JsRuntime::with_dom_shim`].
///
/// # Synchronization
/// Waits for all live [`crate::JsRuntime`] instances in this process to drop
/// before running V8's `SnapshotCreator`. Calling this on a thread that already
/// holds a live [`crate::JsRuntime`] panics immediately instead of deadlocking.
pub fn create_js_snapshot(bootstrap_js: &str) -> Result<Vec<u8>, EvalError> {
    init_v8();
    let _guard = acquire_creator();

    let mut isolate = v8::Isolate::snapshot_creator(None, None);
    let eval_result = {
        v8::scope!(let handle_scope, &mut isolate);
        let context = v8::Context::new(handle_scope, Default::default());
        let run_result = {
            let scope = &mut v8::ContextScope::new(handle_scope, context);
            v8::tc_scope!(let try_catch, scope);

            let Some(code) = v8::String::new(try_catch, bootstrap_js) else {
                return Err(EvalError {
                    message: "failed to allocate V8 snapshot source string".into(),
                    stack: None,
                });
            };

            match v8::Script::compile(try_catch, code, None)
                .and_then(|script| script.run(try_catch))
            {
                Some(_) => {
                    try_catch.perform_microtask_checkpoint();
                    Ok(())
                }
                None => Err(extract_exception(try_catch)),
            }
        };

        handle_scope.set_default_context(context);
        run_result
    };

    if let Err(err) = eval_result {
        // Consume the snapshot creator cleanly even on failure so V8 does not
        // panic/leak when dropping an unfinalized snapshot isolate.
        let _ = isolate.create_blob(v8::FunctionCodeHandling::Clear);
        return Err(err);
    }

    let blob = isolate
        .create_blob(v8::FunctionCodeHandling::Keep)
        .ok_or_else(|| EvalError {
            message: "V8 failed to serialize startup snapshot blob".into(),
            stack: None,
        })?;

    Ok(blob.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DomHandle, JsRuntime};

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
            let dom_a = DomHandle::new(
                "<html><head><title>SnapA</title></head><body></body></html>",
                "https://snap-a.example/",
            );
            let mut rt_a = JsRuntime::from_snapshot(dom_a, snapshot.clone());
            assert_eq!(
                rt_a.eval_to_string("globalThis.buildMiniDoc(__ksCore).summary()")
                    .unwrap(),
                "SnapA@https://snap-a.example/"
            );
        }
        {
            let dom_b = DomHandle::new(
                "<html><head><title>SnapB</title></head><body></body></html>",
                "https://snap-b.example/",
            );
            let mut rt_b = JsRuntime::from_snapshot(dom_b, snapshot);
            assert_eq!(
                rt_b.eval_to_string("globalThis.buildMiniDoc(__ksCore).summary()")
                    .unwrap(),
                "SnapB@https://snap-b.example/"
            );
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
    fn mixed_snapshots_and_creator_are_safe_across_threads() {
        let mut handles = Vec::new();

        for i in 0..3 {
            handles.push(std::thread::spawn(move || {
                let dom = DomHandle::new("<p>default</p>", "https://default.test/");
                let mut rt = JsRuntime::new(dom);
                assert_eq!(
                    rt.eval_to_string(&format!("{i} + 10")).unwrap(),
                    (i + 10).to_string()
                );
            }));
        }

        for i in 0..3 {
            handles.push(std::thread::spawn(move || {
                let dom = DomHandle::new(
                    &format!(
                        "<!doctype html><html><head><title>D{i}</title></head><body></body></html>"
                    ),
                    "https://dom.test/",
                );
                let mut rt = JsRuntime::with_dom_shim(dom).unwrap();
                assert_eq!(
                    rt.eval_to_string("document.title").unwrap(),
                    format!("D{i}")
                );
            }));
        }

        for i in 0..2 {
            handles.push(std::thread::spawn(move || {
                let blob = create_js_snapshot(&format!("globalThis.snapVal = {i};")).unwrap();
                let dom = DomHandle::new("<p>custom</p>", "https://custom.test/");
                let mut rt = JsRuntime::from_snapshot(dom, blob);
                assert_eq!(
                    rt.eval_to_string("globalThis.snapVal").unwrap(),
                    i.to_string()
                );
            }));
        }

        for h in handles {
            h.join().expect("concurrent V8 thread must not panic");
        }
    }

    #[test]
    #[should_panic(expected = "cannot create a JsRuntime")]
    fn same_thread_mixed_snapshots_panics_instead_of_deadlocking() {
        let dom1 = DomHandle::new("<p>a</p>", "https://a.test/");
        let _rt1 = JsRuntime::new(dom1);

        let dom2 = DomHandle::new("<p>b</p>", "https://b.test/");
        let _rt2 = JsRuntime::with_dom_shim(dom2);
    }

    #[test]
    #[should_panic(expected = "cannot call create_js_snapshot")]
    fn same_thread_create_snapshot_with_live_runtime_panics_instead_of_deadlocking() {
        let dom = DomHandle::new("<p>a</p>", "https://a.test/");
        let _rt = JsRuntime::new(dom);

        let _ = create_js_snapshot("globalThis.x = 1;");
    }
}
