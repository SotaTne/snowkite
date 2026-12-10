//! Typed private Rust-to-JavaScript contracts for DOM shim initialization
//! and the initialized page.

mod call;
mod conv;

macro_rules! declare_hooks {
    (@missing $label:literal, $default:expr) => { Ok($default) };
    (@missing $label:literal) => {
        Err(crate::EvalError::message(concat!($label, " were not loaded")))
    };
    (
        $vis:vis $view:ident, $functions:ident, $label:literal;
        $(
            $(#[$meta:meta])*
            $method_vis:vis fn $method:ident($($arg:ident: $arg_ty:ty),* $(,)?)
                -> $ret:ty => $js_name:literal $(, $default:expr)?;
        )*
    ) => {
        pub(crate) struct $functions {
            receiver: v8::Global<v8::Object>,
            $($method: v8::Global<v8::Function>,)*
        }

        impl super::conv::FromHookReturn for $functions {
            fn from_hook_return<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                value: v8::Local<'s, v8::Value>,
            ) -> Result<Self, crate::EvalError> {
                let object = super::call::hook_object(scope, value, $label, &[$($js_name),*])?;
                Ok(Self {
                    receiver: v8::Global::new(scope, object),
                    $($method: super::call::capture(scope, object, $label, $js_name)?,)*
                })
            }
        }

        $vis struct $view<'a> {
            context: &'a mut crate::v8_context::V8Context,
            functions: Option<&'a $functions>,
        }

        impl<'a> $view<'a> {
            pub(crate) fn new(
                context: &'a mut crate::v8_context::V8Context,
                functions: Option<&'a $functions>,
            ) -> Self {
                Self { context, functions }
            }

            $(
                $(#[$meta])*
                $method_vis fn $method(&mut self, $($arg: $arg_ty),*) -> Result<$ret, crate::EvalError> {
                    let Some(functions) = self.functions else {
                        return declare_hooks!(@missing $label $(, $default)?);
                    };
                    super::call::invoke(
                        self.context,
                        &functions.receiver,
                        &functions.$method,
                        ($($arg,)*),
                    )
                }
            )*
        }
    };
}

mod init;
mod page;

pub(crate) use init::{take_init_hooks, InitHookFunctions, InitHooks, PageInitState};
pub(crate) use page::PageHookFunctions;
pub use page::PageHooks;
