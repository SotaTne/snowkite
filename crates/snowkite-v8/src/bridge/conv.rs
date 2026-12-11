//! Conversions between JavaScript call arguments / return values and the
//! Rust types used by typed `declare_core!` entries.

use std::rc::Rc;

use kitesurf_core::DomHandle;

use super::{arg_string, arg_u32, dom_from_scope, set_string, set_u32_array};

/// A parameter of a typed core function.
///
/// Context values such as the page DOM come from the isolate and consume no
/// JavaScript argument. Other values read the next JavaScript argument.
pub(super) trait FromCoreCall: Sized {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        args: &v8::FunctionCallbackArguments<'_>,
        next_arg: &mut i32,
    ) -> Self;
}

/// The page DOM, read from the isolate slot set when the runtime is bound.
impl FromCoreCall for Rc<DomHandle> {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        _args: &v8::FunctionCallbackArguments<'_>,
        _next_arg: &mut i32,
    ) -> Self {
        dom_from_scope(scope)
    }
}

/// `ToUint32`. A missing argument is `undefined`, which becomes `0`.
///
/// If the conversion throws, as it does for a Symbol, the exception reaches
/// the JavaScript caller and the function still runs with `0`.
impl FromCoreCall for u32 {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        args: &v8::FunctionCallbackArguments<'_>,
        next_arg: &mut i32,
    ) -> Self {
        let value = arg_u32(scope, args, *next_arg);
        *next_arg += 1;
        value
    }
}

/// `ToString`. A missing argument is `undefined`, which becomes `"undefined"`.
///
/// If the conversion throws, as it does for a Symbol, the exception reaches
/// the JavaScript caller and the function still runs with `""`.
impl FromCoreCall for String {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        args: &v8::FunctionCallbackArguments<'_>,
        next_arg: &mut i32,
    ) -> Self {
        let value = arg_string(scope, args, *next_arg);
        *next_arg += 1;
        value
    }
}

/// The return value of a typed core function.
pub(super) trait IntoCoreReturn {
    fn set_return(self, scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>);
}

/// Returns `undefined`.
impl IntoCoreReturn for () {
    fn set_return(self, _scope: &mut v8::PinScope<'_, '_>, _rv: &mut v8::ReturnValue<'_>) {}
}

impl IntoCoreReturn for bool {
    fn set_return(self, _scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>) {
        rv.set_bool(self);
    }
}

impl IntoCoreReturn for i32 {
    fn set_return(self, _scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>) {
        rv.set_int32(self);
    }
}

impl IntoCoreReturn for u32 {
    fn set_return(self, _scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>) {
        rv.set_uint32(self);
    }
}

impl IntoCoreReturn for f64 {
    fn set_return(self, _scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>) {
        rv.set_double(self);
    }
}

impl IntoCoreReturn for String {
    fn set_return(self, scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>) {
        set_string(scope, rv, &self);
    }
}

/// Returns a JavaScript array of numbers.
impl IntoCoreReturn for Vec<u32> {
    fn set_return(self, scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>) {
        set_u32_array(scope, rv, &self);
    }
}
