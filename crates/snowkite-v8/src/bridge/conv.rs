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

#[cfg(test)]
mod tests {
    //! Each probe reads its parameters through [`FromCoreCall`], records what
    //! Rust received, and returns through [`IntoCoreReturn`], so a test sees
    //! both sides of the boundary without a DOM function in between.

    use std::cell::RefCell;
    use std::fmt::Debug;
    use std::rc::Rc;

    use super::super::bind_fn;
    use super::{CoreArgs, FromCoreCall, IntoCoreReturn};
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, JsRuntime};

    thread_local! {
        /// What the Rust side of the last probe call received, as `Debug` text.
        static RECEIVED: RefCell<String> = const { RefCell::new(String::new()) };
    }

    fn record(value: &impl Debug) {
        RECEIVED.with(|received| *received.borrow_mut() = format!("{value:?}"));
    }

    /// Read one `T` and return it to JavaScript unchanged.
    fn echo<T: FromCoreCall + IntoCoreReturn + Debug>(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        mut rv: v8::ReturnValue<'_>,
    ) {
        let value = T::from_core_call(scope, &mut CoreArgs::new(&args));
        record(&value);
        value.set_return(scope, &mut rv);
    }

    /// Read `(u32, String)`.
    fn u32_then_string(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue<'_>,
    ) {
        let mut args = CoreArgs::new(&args);
        let number = u32::from_core_call(scope, &mut args);
        let text = String::from_core_call(scope, &mut args);
        record(&(number, text));
    }

    /// Read `(Rc<DomHandle>, u32)`.
    fn dom_then_u32(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue<'_>,
    ) {
        let mut args = CoreArgs::new(&args);
        let _dom = <Rc<DomHandle>>::from_core_call(scope, &mut args);
        let number = u32::from_core_call(scope, &mut args);
        record(&number);
    }

    macro_rules! returning {
        ($($name:ident => $value:expr;)*) => {$(
            fn $name(
                scope: &mut v8::PinScope<'_, '_>,
                _args: v8::FunctionCallbackArguments<'_>,
                mut rv: v8::ReturnValue<'_>,
            ) {
                IntoCoreReturn::set_return($value, scope, &mut rv);
            }
        )*};
    }

    returning! {
        return_unit => ();
        return_bool => true;
        return_i32 => -1i32;
        return_u32 => u32::MAX;
        return_f64 => 0.5f64;
        return_string => String::from("日本語");
        return_u32_vec => vec![0u32, u32::MAX];
    }

    /// Evaluate `source` with the probes bound as globals. Returns
    /// `String(result)` and what Rust last received.
    fn eval(source: &str) -> (String, String) {
        record(&"<not called>");
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = JsRuntime::new(dom, test_host());
        let result = rt
            .with_scope(|scope| {
                let global = scope.get_current_context().global(scope);
                bind_fn(scope, global, "echoU32", echo::<u32>);
                bind_fn(scope, global, "echoString", echo::<String>);
                bind_fn(scope, global, "u32ThenString", u32_then_string);
                bind_fn(scope, global, "domThenU32", dom_then_u32);
                bind_fn(scope, global, "returnUnit", return_unit);
                bind_fn(scope, global, "returnBool", return_bool);
                bind_fn(scope, global, "returnI32", return_i32);
                bind_fn(scope, global, "returnU32", return_u32);
                bind_fn(scope, global, "returnF64", return_f64);
                bind_fn(scope, global, "returnString", return_string);
                bind_fn(scope, global, "returnU32Vec", return_u32_vec);
                let source = v8::String::new(scope, source).unwrap();
                let result = v8::Script::compile(scope, source, None)
                    .and_then(|script| script.run(scope))
                    .expect("probe source must not throw");
                Ok(result.to_rust_string_lossy(scope))
            })
            .unwrap();
        let received = RECEIVED.with(|received| received.borrow().clone());
        (result, received)
    }

    /// Call `call` and report its result, or the name of what it threw.
    fn eval_call(call: &str) -> (String, String) {
        eval(&format!(
            "try {{ String({call}) }} catch (e) {{ 'threw ' + e.constructor.name }}"
        ))
    }

    #[test]
    fn u32_follows_to_uint32() {
        for (argument, expected) in [
            ("", "0"),
            ("undefined", "0"),
            ("null", "0"),
            ("-1", "4294967295"),
            ("2 ** 32", "0"),
            ("2 ** 32 + 5", "5"),
            ("1.9", "1"),
            ("NaN", "0"),
            ("Infinity", "0"),
            ("'12'", "12"),
            ("'x'", "0"),
        ] {
            let (result, received) = eval_call(&format!("echoU32({argument})"));
            assert_eq!(result, expected, "echoU32({argument})");
            assert_eq!(received, expected, "echoU32({argument}) in Rust");
        }
    }

    #[test]
    fn string_follows_to_string() {
        for (argument, expected) in [
            ("", "undefined"),
            ("undefined", "undefined"),
            ("null", "null"),
            ("1.5", "1.5"),
            ("{ toString() { return 'custom'; } }", "custom"),
            ("'日本語'", "日本語"),
        ] {
            let (result, received) = eval_call(&format!("echoString({argument})"));
            assert_eq!(result, expected, "echoString({argument})");
            assert_eq!(
                received,
                format!("{expected:?}"),
                "echoString({argument}) in Rust"
            );
        }
    }

    #[test]
    fn a_throwing_conversion_reaches_js_while_rust_runs_with_the_default() {
        assert_eq!(
            eval_call("echoU32(Symbol())"),
            ("threw TypeError".to_owned(), "0".to_owned())
        );
        assert_eq!(
            eval_call("echoString(Symbol())"),
            ("threw TypeError".to_owned(), "\"\"".to_owned())
        );
        assert_eq!(
            eval_call("echoString({ toString() { throw new RangeError(); } })"),
            ("threw RangeError".to_owned(), "\"\"".to_owned())
        );
    }

    #[test]
    fn arguments_are_read_left_to_right() {
        assert_eq!(eval_call("u32ThenString(7, 'x')").1, "(7, \"x\")");
        // A missing later argument is `undefined`.
        assert_eq!(eval_call("u32ThenString(7)").1, "(7, \"undefined\")");
        // Extra arguments are ignored.
        assert_eq!(eval_call("u32ThenString(7, 'x', 'extra')").1, "(7, \"x\")");
        // The DOM comes from the isolate and reads no argument.
        assert_eq!(eval_call("domThenU32(7)").1, "7");
    }

    #[test]
    fn return_values_become_js_values() {
        for (call, expected) in [
            ("typeof returnUnit()", "undefined"),
            ("typeof returnBool() + ':' + returnBool()", "boolean:true"),
            ("returnI32()", "-1"),
            ("returnU32()", "4294967295"),
            ("returnF64()", "0.5"),
            ("returnString()", "日本語"),
            (
                "Array.isArray(returnU32Vec()) + ':' + JSON.stringify(returnU32Vec())",
                "true:[0,4294967295]",
            ),
        ] {
            assert_eq!(eval(call).0, expected, "{call}");
        }
    }
}
