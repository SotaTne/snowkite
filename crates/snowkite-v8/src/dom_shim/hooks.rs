//! Typed private Rust-to-JavaScript contracts for DOM shim initialization
//! and the initialized page.

mod call;
mod conv;

macro_rules! declare_hooks {
    (
        handles: $handles_vis:vis $handles:ident;

        impl $view:ident<'_> {
            $(
                $(#[$meta:meta])*
                $method_vis:vis fn $method:ident(
                    &mut $this:ident $(, $arg:ident: $arg_ty:ty)* $(,)?
                ) -> Result<$ret:ty, EvalError> as $js_name:literal;
            )*
        }
    ) => {
        $handles_vis struct $handles {
            receiver: v8::Global<v8::Object>,
            $($method: v8::Global<v8::Function>,)*
        }

        impl super::conv::FromHookReturn for $handles {
            fn from_hook_return<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                value: v8::Local<'s, v8::Value>,
            ) -> Result<Self, EvalError> {
                let contract = stringify!($view);
                let object = super::call::hook_object(scope, value, contract, &[$($js_name),*])?;
                Ok(Self {
                    receiver: v8::Global::new(scope, object),
                    $($method: super::call::capture(scope, object, contract, $js_name)?,)*
                })
            }
        }

        impl $view<'_> {
            $(
                $(#[$meta])*
                $method_vis fn $method(&mut $this, $($arg: $arg_ty),*) -> Result<$ret, EvalError> {
                    $this.handles
                        .map(|handles| {
                            super::call::invoke(
                                $this.context,
                                &handles.receiver,
                                &handles.$method,
                                ($($arg,)*),
                            )
                        })
                        .transpose()
                        .map(Option::unwrap_or_default)
                }
            )*
        }
    };
}

mod init;
mod page;

pub(crate) use init::{take_init_hooks, InitHooks, PageInitState};
pub(crate) use page::PageHookHandles;
pub use page::PageHooks;
