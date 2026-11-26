use std::sync::Mutex;

use crate::error::{extract_exception, EvalError};
use crate::isolate::init_v8;

static SNAPSHOT_LOCK: Mutex<()> = Mutex::new(());

/// Compile and execute a pure-JavaScript bootstrap bundle into a V8 Startup
/// Snapshot blob.
///
/// The resulting bytes can be embedded (e.g. via `include_bytes!`) or kept in
/// memory and passed to [`crate::JsRuntime::from_snapshot`] so each new isolate
/// boots with the pre-initialized JS heap (such as `dom-shim`) already loaded,
/// without requiring any `ExternalReferences` for Rust host callbacks.
pub fn create_js_snapshot(bootstrap_js: &str) -> Result<Vec<u8>, EvalError> {
    init_v8();
    let _guard = SNAPSHOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());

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

            match v8::Script::compile(try_catch, code, None) {
                Some(script) => match script.run(try_catch) {
                    Some(_) => {
                        try_catch.perform_microtask_checkpoint();
                        Ok(())
                    }
                    None => Err(extract_exception(try_catch)),
                },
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
}
