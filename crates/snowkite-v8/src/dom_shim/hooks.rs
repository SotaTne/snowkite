//! Typed private Rust-to-JavaScript contracts for DOM shim initialization
//! and the initialized page.

mod call;
mod conv;

macro_rules! declare_hook_handles {
    ($vis:vis $handles:ident, $contract:ident; $($method:ident as $js_name:literal;)*) => {
        $vis struct $handles {
            receiver: v8::Global<v8::Object>,
            $($method: v8::Global<v8::Function>,)*
        }

        impl super::conv::FromHookReturn for $handles {
            fn from_hook_return<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                value: v8::Local<'s, v8::Value>,
            ) -> Result<Self, EvalError> {
                let contract = stringify!($contract);
                let object = super::call::hook_object(scope, value, contract, &[$($js_name),*])?;
                Ok(Self {
                    receiver: v8::Global::new(scope, object),
                    $($method: super::call::capture(scope, object, contract, $js_name)?,)*
                })
            }
        }
    };
}

macro_rules! declare_hooks {
    (
        handles: $handles_vis:vis $handles:ident;

        impl $owner:ident {
            $(
                $(#[$meta:meta])*
                $method_vis:vis fn $method:ident(
                    &$this:ident,
                    $context:ident: &mut V8Context
                    $(, $arg:ident: $arg_ty:ty)* $(,)?
                ) -> Result<$ret:ty, EvalError> as $js_name:literal;
            )*
        }
    ) => {
        declare_hook_handles!($handles_vis $handles, $owner; $($method as $js_name;)*);

        impl $owner {
            $(
                $(#[$meta])*
                $method_vis fn $method(
                    &$this,
                    $context: &mut V8Context,
                    $($arg: $arg_ty),*
                ) -> Result<$ret, EvalError> {
                    super::call::invoke(
                        $context,
                        &$this.receiver,
                        &$this.$method,
                        ($($arg,)*),
                    )
                }
            )*
        }
    };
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
        declare_hook_handles!($handles_vis $handles, $view; $($method as $js_name;)*);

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
