use crate::dom_shim::InitialPageState;
use crate::v8_context::V8Context;
use crate::EvalError;

use super::conv::{FromHookReturn, ToHookArg};
use super::page::PageHookHandles;
use super::task::TaskHookHandles;

pub(crate) struct InitializedHooks {
    pub page: PageHookHandles,
    pub tasks: TaskHookHandles,
}

impl FromHookReturn for InitializedHooks {
    fn from_hook_return<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let object =
            super::call::hook_object(scope, value, "InitializedHooks", &["page", "tasks"])?;
        let mut group = |name: &str| {
            let key = name.to_hook_arg(scope)?;
            object
                .get(scope, key)
                .ok_or_else(|| EvalError::message(format!("missing {name} hooks")))
        };
        let page = group("page")?;
        let tasks = group("tasks")?;
        Ok(Self {
            page: PageHookHandles::from_hook_return(scope, page)?,
            tasks: TaskHookHandles::from_hook_return(scope, tasks)?,
        })
    }
}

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
        ) -> Result<InitializedHooks, EvalError> as "initializePage";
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
mod tests;
