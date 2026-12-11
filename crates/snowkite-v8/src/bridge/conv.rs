//! Conversions between JavaScript values and the Rust types used by typed
//! `declare_core!` entries.

use std::rc::Rc;

use kitesurf_core::DomHandle;

use super::{dom_from_scope, string_from_value, u32_array, u32_from_value};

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
pub(super) trait FromCoreCall: Sized {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, args: &mut CoreArgs<'_, '_>) -> Self;
}

/// The page DOM, read from the isolate slot set when the runtime is bound.
/// It reads no argument.
impl FromCoreCall for Rc<DomHandle> {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, _args: &mut CoreArgs<'_, '_>) -> Self {
        dom_from_scope(scope)
    }
}

/// A value converted from the next JavaScript argument.
impl<T: FromJsValue> FromCoreCall for T {
    fn from_core_call(scope: &mut v8::PinScope<'_, '_>, args: &mut CoreArgs<'_, '_>) -> Self {
        T::from_js(scope, args.next_value())
    }
}

/// A Rust value converted from one JavaScript value.
pub(super) trait FromJsValue: Sized {
    fn from_js(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> Self;
}

/// `ToUint32`. A missing argument is `undefined`, which becomes `0`.
///
/// If the conversion throws, as it does for a Symbol, the exception reaches
/// the JavaScript caller and the function still runs with `0`.
impl FromJsValue for u32 {
    fn from_js(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> Self {
        u32_from_value(scope, value)
    }
}

/// `ToString`. A missing argument is `undefined`, which becomes `"undefined"`.
///
/// If the conversion throws, as it does for a Symbol, the exception reaches
/// the JavaScript caller and the function still runs with `""`.
impl FromJsValue for String {
    fn from_js(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> Self {
        string_from_value(scope, value)
    }
}

/// The JavaScript value a typed core function returns.
pub(super) trait IntoJsValue {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value>;
}

/// `undefined`.
impl IntoJsValue for () {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        v8::undefined(scope).into()
    }
}

impl IntoJsValue for bool {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        v8::Boolean::new(scope, self).into()
    }
}

impl IntoJsValue for i32 {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        v8::Integer::new(scope, self).into()
    }
}

impl IntoJsValue for u32 {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        v8::Integer::new_from_unsigned(scope, self).into()
    }
}

impl IntoJsValue for f64 {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        v8::Number::new(scope, self).into()
    }
}

/// A string, or `undefined` if it is too long for V8.
impl IntoJsValue for String {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        match v8::String::new(scope, &self) {
            Some(string) => string.into(),
            None => v8::undefined(scope).into(),
        }
    }
}

/// An array of numbers.
impl IntoJsValue for Vec<u32> {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        u32_array(scope, &self).into()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::super::bind_fn;
    use super::{CoreArgs, FromCoreCall, FromJsValue, IntoJsValue};
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, JsRuntime};

    /// Run `f` in a fresh runtime. Exceptions are caught, not thrown.
    fn with_scope(
        f: impl FnOnce(&mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>),
    ) {
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());
        rt.with_scope(|scope| {
            f(scope);
            Ok(())
        })
        .unwrap();
    }

    /// Evaluate a JavaScript expression.
    fn js<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> v8::Local<'s, v8::Value> {
        let source = v8::String::new(scope, source).unwrap();
        v8::Script::compile(scope, source, None)
            .and_then(|script| script.run(scope))
            .expect("test expression must evaluate")
    }

    // FromJsValue

    #[test]
    fn u32_from_js_follows_to_uint32() {
        with_scope(|scope| {
            for (source, expected) in [
                ("undefined", 0),
                ("null", 0),
                ("-1", u32::MAX),
                ("2 ** 32", 0),
                ("2 ** 32 + 5", 5),
                ("1.9", 1),
                ("NaN", 0),
                ("Infinity", 0),
                ("'12'", 12),
                ("'x'", 0),
            ] {
                let value = js(scope, source);
                assert_eq!(u32::from_js(scope, value), expected, "{source}");
                assert!(!scope.has_caught(), "{source}");
            }
        });
    }

    #[test]
    fn u32_from_js_is_0_when_the_conversion_throws() {
        with_scope(|scope| {
            let value = js(scope, "Symbol()");
            assert_eq!(u32::from_js(scope, value), 0);
            assert!(scope.has_caught());
        });
    }

    #[test]
    fn string_from_js_follows_to_string() {
        with_scope(|scope| {
            for (source, expected) in [
                ("undefined", "undefined"),
                ("null", "null"),
                ("1.5", "1.5"),
                ("({ toString() { return 'custom'; } })", "custom"),
                ("'日本語'", "日本語"),
            ] {
                let value = js(scope, source);
                assert_eq!(String::from_js(scope, value), expected, "{source}");
                assert!(!scope.has_caught(), "{source}");
            }
        });
    }

    #[test]
    fn string_from_js_is_empty_when_the_conversion_throws() {
        with_scope(|scope| {
            for source in ["Symbol()", "({ toString() { throw new RangeError(); } })"] {
                let value = js(scope, source);
                assert_eq!(String::from_js(scope, value), "", "{source}");
                assert!(scope.has_caught(), "{source}");
                scope.reset();
            }
        });
    }

    // IntoJsValue

    #[test]
    fn unit_into_js_is_undefined() {
        with_scope(|scope| {
            assert!(().into_js(scope).is_undefined());
        });
    }

    #[test]
    fn bool_into_js_is_a_boolean() {
        with_scope(|scope| {
            assert!(true.into_js(scope).is_true());
            assert!(false.into_js(scope).is_false());
        });
    }

    #[test]
    fn i32_into_js_keeps_the_sign() {
        with_scope(|scope| {
            for value in [-1, i32::MIN, i32::MAX] {
                let js_value = value.into_js(scope);
                assert!(js_value.is_int32(), "{value}");
                assert_eq!(js_value.int32_value(scope), Some(value));
            }
        });
    }

    #[test]
    fn u32_into_js_keeps_values_above_i32_max() {
        with_scope(|scope| {
            for value in [0, u32::MAX] {
                let js_value = value.into_js(scope);
                assert!(js_value.is_uint32(), "{value}");
                assert_eq!(js_value.uint32_value(scope), Some(value));
            }
        });
    }

    #[test]
    fn f64_into_js_is_a_number() {
        with_scope(|scope| {
            let js_value = 0.5.into_js(scope);
            assert!(js_value.is_number());
            assert_eq!(js_value.number_value(scope), Some(0.5));
        });
    }

    #[test]
    fn string_into_js_is_a_string() {
        with_scope(|scope| {
            let js_value = String::from("日本語").into_js(scope);
            assert!(js_value.is_string());
            assert_eq!(js_value.to_rust_string_lossy(scope), "日本語");
        });
    }

    #[test]
    fn u32_vec_into_js_is_an_array_of_numbers() {
        with_scope(|scope| {
            let js_value = vec![0, u32::MAX].into_js(scope);
            let array = v8::Local::<v8::Array>::try_from(js_value).expect("an array");
            assert_eq!(array.length(), 2);
            for (index, expected) in [0, u32::MAX].into_iter().enumerate() {
                let item = array.get_index(scope, index as u32).unwrap();
                assert!(item.is_uint32());
                assert_eq!(item.uint32_value(scope), Some(expected));
            }
        });
    }

    // FromCoreCall

    thread_local! {
        static READ: RefCell<Option<(u32, String)>> = const { RefCell::new(None) };
    }

    /// Read `(Rc<DomHandle>, u32, String)` as a typed core function does.
    fn read_dom_u32_string(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue<'_>,
    ) {
        let mut args = CoreArgs::new(&args);
        let _dom = <Rc<DomHandle>>::from_core_call(scope, &mut args);
        let number = u32::from_core_call(scope, &mut args);
        let text = String::from_core_call(scope, &mut args);
        READ.with(|read| *read.borrow_mut() = Some((number, text)));
    }

    #[test]
    fn core_call_reads_arguments_left_to_right() {
        with_scope(|scope| {
            let global = scope.get_current_context().global(scope);
            bind_fn(scope, global, "read", read_dom_u32_string);
            for (call, number, text) in [
                // The DOM reads no argument, so 7 is the `u32`.
                ("read(7, 'x')", 7, "x"),
                // Missing arguments are `undefined`.
                ("read(7)", 7, "undefined"),
                ("read()", 0, "undefined"),
                // Extra arguments are ignored.
                ("read(7, 'x', 'extra')", 7, "x"),
            ] {
                js(scope, call);
                let read = READ.with(|read| read.borrow_mut().take());
                assert_eq!(read, Some((number, text.to_owned())), "{call}");
            }
        });
    }
}
