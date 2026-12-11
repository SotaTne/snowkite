//! V8 Startup Snapshot embedding and creation (`DOM_SHIM_SNAPSHOT`, `create_js_snapshot`).

use std::sync::Once;

use crate::error::{extract_exception, EvalError};
use crate::snapshot_gate::acquire_creator;

static V8_INIT: Once = Once::new();

/// Initialize the global V8 platform once per process.
pub fn init_v8() {
    V8_INIT.call_once(|| {
        let platform = v8::new_default_platform(0, false).make_shared();
        v8::V8::initialize_platform(platform);
        v8::V8::initialize();
    });
}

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
    use std::borrow::Cow;

    use super::*;
    use crate::host_callbacks::test_host;
    use crate::snapshot_gate::SnapshotKey;
    use crate::v8_context::V8Context;
    use crate::{DomHandle, InitialPageState, JsRuntime};

    fn boot_snapshot(blob: Vec<u8>) -> V8Context {
        let key = SnapshotKey::from_bytes(&blob, DOM_SHIM_SNAPSHOT);
        let params =
            v8::CreateParams::default().snapshot_blob(v8::StartupData::from(Cow::Owned(blob)));
        V8Context::new(params, key)
    }

    fn eval_to_string(context: &mut V8Context, source: &str) -> String {
        context
            .with_scope(|scope| {
                let source = v8::String::new(scope, source).unwrap();
                let result = v8::Script::compile(scope, source, None)
                    .and_then(|script| script.run(scope))
                    .ok_or_else(|| extract_exception(scope))?;
                Ok(result.to_rust_string_lossy(scope))
            })
            .unwrap()
    }

    #[test]
    fn startup_snapshot_boots_pure_js_into_separate_isolates() {
        let snapshot = create_js_snapshot(
            r#"
            globalThis.count = 0;
            globalThis.bump = function bump() {
                return ++globalThis.count;
            };
            "#,
        )
        .expect("snapshot creation should succeed");
        assert!(!snapshot.is_empty());

        // Use one isolate at a time on this thread, as callers do.
        {
            let mut context = boot_snapshot(snapshot.clone());
            assert_eq!(eval_to_string(&mut context, "bump(); bump()"), "2");
        }
        {
            let mut context = boot_snapshot(snapshot);
            assert_eq!(eval_to_string(&mut context, "bump()"), "1");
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
                let mut rt = JsRuntime::new(dom, test_host());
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
                let initial_page_state = InitialPageState::for_url(dom.base_url());
                let mut rt =
                    JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();
                assert_eq!(
                    rt.eval_to_string("document.title").unwrap(),
                    format!("D{i}")
                );
            }));
        }

        for i in 0..2 {
            handles.push(std::thread::spawn(move || {
                let blob = create_js_snapshot(&format!("globalThis.snapVal = {i};")).unwrap();
                let mut context = boot_snapshot(blob);
                assert_eq!(
                    eval_to_string(&mut context, "globalThis.snapVal"),
                    i.to_string()
                );
            }));
        }

        for h in handles {
            h.join().expect("concurrent V8 thread must not panic");
        }
    }
}
