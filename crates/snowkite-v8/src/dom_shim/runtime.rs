//! Page-specific V8 state, kept with the isolate that created its handles.
use super::hooks::{take_init_hooks, InitHooks, InitializedHooks, PageHooks, TaskHooks};
use super::initialize::{decode_html, initialize_page};
use super::InitialPageState;
use crate::bridge::DomRegistryHandle;
use crate::v8_context::V8Context;
use crate::{DomHandle, EvalError, HostCallbacksHandle, JsRuntime};
use std::rc::Rc;

pub struct PageBindings {
    hooks: InitializedHooks,
    dom: Rc<DomHandle>,
}

impl PageBindings {
    fn initialize(
        context: &mut V8Context,
        dom: DomHandle,
        init: InitHooks,
        state: &InitialPageState,
        charset: &str,
        decoder: Option<v8::Global<v8::Object>>,
    ) -> Result<Self, EvalError> {
        let dom = Rc::new(dom);
        context.set_slot(DomRegistryHandle::new(&dom));
        let hooks = initialize_page(context, init, state, charset, decoder)?;
        Ok(Self { hooks, dom })
    }
}

/// A fully initialized page. Its DOM and hooks cannot outlive their isolate.
pub type PageRuntime = JsRuntime<PageBindings>;

impl PageRuntime {
    /// Create a fresh stateless V8 isolate from the build-time `dom-shim`
    /// Startup Snapshot with explicit [`InitialPageState`] and a caller-supplied
    /// [`HostCallbacksHandle`].
    pub fn with_dom_shim(
        dom: DomHandle,
        initial_page_state: &InitialPageState,
        host: HostCallbacksHandle,
    ) -> Result<Self, EvalError> {
        let mut context = V8Context::from_dom_shim_snapshot();
        let init = take_init_hooks(&mut context)?;
        Self::bind(context, host, |context| {
            PageBindings::initialize(context, dom, init, initial_page_state, "UTF-8", None)
        })
    }

    /// Decode an HTTP document, then boot its DOM in the same V8 isolate.
    pub fn with_html_bytes(
        bytes: Vec<u8>,
        content_type: &str,
        state: &InitialPageState,
        host: HostCallbacksHandle,
    ) -> Result<(Self, String), EvalError> {
        let mut context = V8Context::from_dom_shim_snapshot();
        let init = take_init_hooks(&mut context)?;
        let document = decode_html(&mut context, &init, bytes, content_type)?;
        let dom = DomHandle::new(&document.html, &state.page_url);
        Self::bind(context, host, |context| {
            PageBindings::initialize(
                context,
                dom,
                init,
                state,
                &document.character_set,
                document.decoder_core,
            )
        })
        .map(|runtime| (runtime, document.html))
    }

    pub fn hooks(&mut self) -> PageHooks<'_> {
        let (context, bindings) = self.bound_context();
        PageHooks::new(context, &bindings.hooks.page)
    }

    pub fn task_hooks(&mut self) -> TaskHooks<'_> {
        let (context, bindings) = self.bound_context();
        TaskHooks::new(context, &bindings.hooks.tasks)
    }

    pub fn dom(&self) -> &DomHandle {
        &self.bindings().dom
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_callbacks::test_host;

    fn dom_shim_runtime(url: &str) -> PageRuntime {
        let state = InitialPageState::for_url(url);
        let dom = DomHandle::new("<p></p>", &state.page_url);
        JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap()
    }

    #[test]
    fn isolates_are_stateless_and_isolated() {
        // Sequential sessions on the same thread: drop rt_a before creating rt_b.
        {
            let mut rt_a = dom_shim_runtime("https://a.example/");
            rt_a.eval_to_string("globalThis.shared = 42").unwrap();
            assert_eq!(rt_a.eval_to_string("globalThis.shared").unwrap(), "42");
            assert_eq!(
                rt_a.eval_to_string("document.URL").unwrap(),
                "https://a.example/"
            );
        }
        {
            let mut rt_b = dom_shim_runtime("https://b.example/");
            assert_eq!(
                rt_b.eval_to_string("typeof globalThis.shared").unwrap(),
                "undefined"
            );
            assert_eq!(
                rt_b.eval_to_string("document.URL").unwrap(),
                "https://b.example/"
            );
        }

        // Concurrent sessions on separate threads.
        let t1 = std::thread::spawn(|| {
            let mut rt = dom_shim_runtime("https://t1.example/");
            rt.eval_to_string("globalThis.tag = 't1'; document.URL + '|' + globalThis.tag")
                .unwrap()
        });
        let t2 = std::thread::spawn(|| {
            let mut rt = dom_shim_runtime("https://t2.example/");
            rt.eval_to_string("typeof globalThis.tag + '|' + document.URL")
                .unwrap()
        });
        assert_eq!(t1.join().unwrap(), "https://t1.example/|t1");
        assert_eq!(t2.join().unwrap(), "undefined|https://t2.example/");
    }
}
