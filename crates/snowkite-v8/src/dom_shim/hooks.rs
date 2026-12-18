//! Typed private Rust-to-JavaScript contracts for DOM shim initialization
//! and the initialized page.

mod call;
mod conv;
#[cfg(test)]
mod test_support;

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

        #[cfg(test)]
        const ALL: &[tests::HookTest] = &[$(($js_name, tests::cases::$method)),*];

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

        // Every declared hook needs a matching behavior check.
        #[cfg(test)]
        const ALL: &[tests::HookTest] = &[$(($js_name, tests::cases::$method)),*];

        impl $view<'_> {
            $(
                $(#[$meta])*
                $method_vis fn $method(&mut $this, $($arg: $arg_ty),*) -> Result<$ret, EvalError> {
                    super::call::invoke(
                        $this.context,
                        &$this.handles.receiver,
                        &$this.handles.$method,
                        ($($arg,)*),
                    )
                }
            )*
        }
    };
}

mod init;
mod page;
mod task;

pub(crate) use init::InitializedHooks;
pub(crate) use init::{take_init_hooks, InitHooks, PageInitState};
pub use page::PageHooks;
pub use task::TaskHooks;
