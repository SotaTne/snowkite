use crate::dom_shim::InitialPageState;
use crate::v8_context::V8Context;
use crate::EvalError;

use super::conv::{FromHookReturn, ToHookArg};
use super::page::PageHookHandles;

const INIT_HOOKS_GLOBAL: &str = "__snowkiteInitHooks";

declare_hooks! {
    handles: pub(crate) InitHooks;

    impl InitHooks {
        pub(crate) fn decode_html(
            &self,
            context: &mut V8Context,
            core: &v8::Global<v8::Object>,
            bytes: Vec<u8>,
            content_type: &str,
        ) -> Result<DecodedHtml, EvalError> as "decodeHtml";

        pub(crate) fn initialize_page(
            &self,
            context: &mut V8Context,
            core: &v8::Global<v8::Object>,
            state: PageInitState<'_>,
        ) -> Result<PageHookHandles, EvalError> as "initializePage";
    }
}

pub(crate) fn take_init_hooks(context: &mut V8Context) -> Result<InitHooks, EvalError> {
    context.with_scope(|scope| {
        let global = scope.get_current_context().global(scope);
        let key = INIT_HOOKS_GLOBAL.to_hook_arg(scope)?;
        let value = global
            .get(scope, key)
            .filter(|value| !value.is_undefined())
            .ok_or_else(|| EvalError::message(format!("missing {INIT_HOOKS_GLOBAL}")))?;

        // Only Rust keeps the entry points once page initialization starts.
        if global.delete(scope, key) != Some(true) {
            return Err(EvalError::message(format!(
                "could not remove {INIT_HOOKS_GLOBAL}"
            )));
        }
        InitHooks::from_hook_return(scope, value)
    })
}

pub(crate) struct DecodedHtml {
    pub html: String,
    pub charset: String,
}

impl FromHookReturn for DecodedHtml {
    fn from_hook_return<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let object = v8::Local::<v8::Object>::try_from(value)
            .map_err(|_| EvalError::message("decodeHtml must return an object"))?;
        let mut read_string = |name: &str| {
            let key = name.to_hook_arg(scope)?;
            object
                .get(scope, key)
                .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
                .map(|value| value.to_rust_string_lossy(scope))
                .ok_or_else(|| {
                    EvalError::message(format!("decodeHtml must return a string {name}"))
                })
        };
        Ok(Self {
            html: read_string("html")?,
            charset: read_string("charset")?,
        })
    }
}

pub(crate) struct PageInitState<'a> {
    pub state: &'a InitialPageState,
    pub character_set: &'a str,
}

impl ToHookArg for PageInitState<'_> {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        let object = v8::Object::new(scope);
        for (key, value) in self.state.string_entries(self.character_set) {
            let key = key.to_hook_arg(scope)?;
            let value = value.to_hook_arg(scope)?;
            object.set(scope, key, value);
        }
        for (key, pairs) in self.state.pair_entries() {
            let key = key.to_hook_arg(scope)?;
            let pairs = pairs.to_hook_arg(scope)?;
            object.set(scope, key, pairs);
        }
        Ok(object.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_callbacks::test_host;
    use crate::snapshot_gate::SnapshotKey;
    use crate::JsRuntime;

    #[test]
    fn snapshot_init_hooks_decode_html_before_initializing_the_page() {
        let state = InitialPageState::for_url("https://example.test/");
        let bytes = b"<meta charset=shift_jis><p id=result>\x82\xa0</p>";
        let (mut runtime, html) =
            JsRuntime::with_html_bytes(bytes.to_vec(), "text/html", &state, test_host()).unwrap();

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
                        drainCookieWrites() {}, setCookieString() {}, drainStorageOps() {},
                        drainLifecycleEvents() {}, invokeTimer: null, resolveFetch() {},
                        rejectFetch() {},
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
            .contains("PageHooks.invokeTimer must be a function"));
    }
}
