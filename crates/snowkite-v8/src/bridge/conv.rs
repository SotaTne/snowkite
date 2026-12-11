//! Conversions between JavaScript call arguments / return values and the
//! Rust types used by typed `declare_core!` entries.

use std::rc::Rc;

use kitesurf_core::DomHandle;

use super::{dom_from_scope, set_string, set_u32_array, string_from_value, u32_from_value};

/// The JavaScript arguments of one call, read left to right.
pub(super) struct CoreArgs<'a, 's> {
    args: &'a v8::FunctionCallbackArguments<'s>,
    next: i32,
}

impl<'a, 's> CoreArgs<'a, 's> {
    pub(super) fn new(args: &'a v8::FunctionCallbackArguments<'s>) -> Self {
        Self { args, next: 0 }
    }

    /// Return the next argument and move past it. Past the last argument this
    /// is `undefined`, as V8 returns for an out-of-range index.
    pub(super) fn next_value(&mut self) -> v8::Local<'s, v8::Value> {
        let value = self.args.get(self.next);
        self.next += 1;
        value
    }
}

/// A parameter of a typed core function.
///
/// Context values such as the page DOM come from the isolate and read no
/// argument. Other values convert [`CoreArgs::next_value`].
pub(super) trait FromCoreCall: Sized {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, args: &mut CoreArgs<'_, '_>) -> Self;
}

/// The page DOM, read from the isolate slot set when the runtime is bound.
impl FromCoreCall for Rc<DomHandle> {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, _args: &mut CoreArgs<'_, '_>) -> Self {
        dom_from_scope(scope)
    }
}

/// `ToUint32`. A missing argument is `undefined`, which becomes `0`.
///
/// If the conversion throws, as it does for a Symbol, the exception reaches
/// the JavaScript caller and the function still runs with `0`.
impl FromCoreCall for u32 {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, args: &mut CoreArgs<'_, '_>) -> Self {
        u32_from_value(scope, args.next_value())
    }
}

/// `ToString`. A missing argument is `undefined`, which becomes `"undefined"`.
///
/// If the conversion throws, as it does for a Symbol, the exception reaches
/// the JavaScript caller and the function still runs with `""`.
impl FromCoreCall for String {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, args: &mut CoreArgs<'_, '_>) -> Self {
        string_from_value(scope, args.next_value())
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
