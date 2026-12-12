//! Conversions between JavaScript values and the Rust types used by typed
//! `declare_core!` entries.

use std::rc::Rc;

use kitesurf_core::DomHandle;

use super::documents::document_of;
use super::{string_from_value, throw_error, u32_array, u32_from_value};

/// The JavaScript arguments of one call, read left to right.
pub(super) struct CoreArgs<'a, 's> {
    args: &'a v8::FunctionCallbackArguments<'s>,
    next: i32,
}

impl<'a, 's> CoreArgs<'a, 's> {
    pub(super) fn new(args: &'a v8::FunctionCallbackArguments<'s>) -> Self {
        Self { args, next: 0 }
    }

    /// The receiver of the call.
    pub(super) fn this(&self) -> v8::Local<'s, v8::Object> {
        self.args.this()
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
/// `None` means the call cannot go on. The implementation has thrown, and the
/// function returns without running its body.
pub(super) trait FromCoreCall: Sized {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        args: &mut CoreArgs<'_, '_>,
    ) -> Option<Self>;
}

/// The document `this` names. It reads no argument. If `this` is not a
/// `DomHandle` object naming a live document, a `TypeError` is thrown.
impl FromCoreCall for Rc<DomHandle> {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        args: &mut CoreArgs<'_, '_>,
    ) -> Option<Self> {
        document_of(scope, args.this())
    }
}

/// A value converted from the next JavaScript argument.
impl<T: FromJsValue> FromCoreCall for T {
    fn from_core_call(
        scope: &mut v8::PinScope<'_, '_>,
        args: &mut CoreArgs<'_, '_>,
    ) -> Option<Self> {
        Some(T::from_js(scope, args.next_value()))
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

/// `ToNumber`, or `NaN` if the conversion throws.
impl FromJsValue for f64 {
    fn from_js(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> Self {
        value.number_value(scope).unwrap_or(f64::NAN)
    }
}

/// `None` for `undefined` and `null`, as wasm-bindgen reads `Option<f64>`.
/// Any other value is converted as `f64`.
impl FromJsValue for Option<f64> {
    fn from_js(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> Self {
        if value.is_null_or_undefined() {
            None
        } else {
            Some(f64::from_js(scope, value))
        }
    }
}

/// The elements of a `Float64Array` or an array, each converted as `f64`.
/// Any other value is empty.
impl FromJsValue for Vec<f64> {
    fn from_js(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> Self {
        let len = if let Ok(array) = v8::Local::<v8::Float64Array>::try_from(value) {
            array.length()
        } else if let Ok(array) = v8::Local::<v8::Array>::try_from(value) {
            array.length() as usize
        } else {
            return Vec::new();
        };
        let object = v8::Local::<v8::Object>::try_from(value).expect("an array is an object");
        (0..len as u32)
            .map(|index| match object.get_index(scope, index) {
                Some(item) => f64::from_js(scope, item),
                None => f64::NAN,
            })
            .collect()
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

/// An array of numbers.
impl IntoJsValue for Vec<f64> {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        let array = v8::Array::new(scope, self.len() as i32);
        for (index, value) in self.into_iter().enumerate() {
            let number = v8::Number::new(scope, value);
            array.set_index(scope, index as u32, number.into());
        }
        array.into()
    }
}

/// The `Ok` value, or for `Err` an `Error` with the message thrown to the
/// JavaScript caller.
impl<T: IntoJsValue> IntoJsValue for Result<T, String> {
    fn into_js<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        match self {
            Ok(value) => value.into_js(scope),
            Err(message) => {
                throw_error(scope, &message);
                v8::undefined(scope).into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::super::{add_page_core, bind_fn, create_core};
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

    #[test]
    fn f64_from_js_follows_to_number() {
        with_scope(|scope| {
            for (source, expected) in [
                ("1.5", 1.5),
                ("-0.25", -0.25),
                ("'2'", 2.0),
                ("null", 0.0),
                ("true", 1.0),
            ] {
                let value = js(scope, source);
                assert_eq!(f64::from_js(scope, value), expected, "{source}");
            }
            for source in ["undefined", "'x'"] {
                let value = js(scope, source);
                assert!(f64::from_js(scope, value).is_nan(), "{source}");
            }
            let value = js(scope, "Symbol()");
            assert!(f64::from_js(scope, value).is_nan());
            assert!(scope.has_caught());
        });
    }

    #[test]
    fn optional_f64_from_js_is_none_for_undefined_and_null() {
        with_scope(|scope| {
            for (source, expected) in [
                ("undefined", None),
                ("null", None),
                ("0", Some(0.0)),
                ("2.5", Some(2.5)),
            ] {
                let value = js(scope, source);
                assert_eq!(<Option<f64>>::from_js(scope, value), expected, "{source}");
            }
        });
    }

    #[test]
    fn f64_vec_from_js_reads_float64_arrays_and_arrays() {
        with_scope(|scope| {
            for (source, expected) in [
                ("new Float64Array([1.5, -2])", vec![1.5, -2.0]),
                ("[1.5, '2']", vec![1.5, 2.0]),
                ("new Float64Array(0)", vec![]),
                ("undefined", vec![]),
                ("'1,2'", vec![]),
            ] {
                let value = js(scope, source);
                assert_eq!(<Vec<f64>>::from_js(scope, value), expected, "{source}");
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

    #[test]
    fn f64_vec_into_js_is_an_array_of_numbers() {
        with_scope(|scope| {
            let js_value = vec![0.5, f64::NAN].into_js(scope);
            let array = v8::Local::<v8::Array>::try_from(js_value).expect("an array");
            assert_eq!(array.length(), 2);
            let first = array.get_index(scope, 0).unwrap();
            assert_eq!(first.number_value(scope), Some(0.5));
            let second = array.get_index(scope, 1).unwrap();
            assert!(second.is_number() && second.number_value(scope).unwrap().is_nan());
        });
    }

    #[test]
    fn result_into_js_returns_ok_and_throws_err() {
        with_scope(|scope| {
            let ok: Result<u32, String> = Ok(7);
            assert_eq!(ok.into_js(scope).uint32_value(scope), Some(7));
            assert!(!scope.has_caught());

            let err: Result<u32, String> = Err("bad easing".to_owned());
            assert!(err.into_js(scope).is_undefined());
            assert!(scope.has_caught());
            let exception = scope.exception().unwrap();
            assert!(exception.is_native_error());
            assert_eq!(exception.to_rust_string_lossy(scope), "Error: bad easing");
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
        let dom = <Rc<DomHandle>>::from_core_call(scope, &mut args);
        let number = u32::from_core_call(scope, &mut args);
        let text = String::from_core_call(scope, &mut args);
        assert!(dom.is_some(), "`this` names the page document");
        READ.with(|read| *read.borrow_mut() = number.zip(text));
    }

    #[test]
    fn core_call_reads_arguments_left_to_right() {
        with_scope(|scope| {
            // The DOM comes from `this`, a page `core`.
            let core = create_core(scope);
            add_page_core(scope, core);
            bind_fn(scope, core, "read", read_dom_u32_string);
            let global = scope.get_current_context().global(scope);
            let key = v8::String::new(scope, "core").unwrap();
            global.set(scope, key.into(), core.into());
            for (call, number, text) in [
                // The DOM reads no argument, so 7 is the `u32`.
                ("core.read(7, 'x')", 7, "x"),
                // Missing arguments are `undefined`.
                ("core.read(7)", 7, "undefined"),
                ("core.read()", 0, "undefined"),
                // Extra arguments are ignored.
                ("core.read(7, 'x', 'extra')", 7, "x"),
            ] {
                js(scope, call);
                let read = READ.with(|read| read.borrow_mut().take());
                assert_eq!(read, Some((number, text.to_owned())), "{call}");
            }
        });
    }
}
