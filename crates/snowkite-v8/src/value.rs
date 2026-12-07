//! Typed JavaScript values extracted directly from V8 handles.

/// Typed argument passed to [`crate::JsRuntime::call_function_on`].
#[derive(Debug, Clone, PartialEq)]
pub enum JsCallArg {
    /// Reference to a previously retained V8 handle by object ID.
    ObjectId(u64),
    /// JSON-encoded literal value (parsed via `v8::json::parse`).
    Json(String),
    /// Explicit `undefined` argument.
    Undefined,
}

/// Result of evaluating a JavaScript expression via [`crate::JsRuntime::eval`].
#[derive(Debug, Clone, PartialEq)]
pub enum JsValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Function {
        description: String,
    },
    Symbol {
        description: String,
    },
    BigInt {
        description: String,
    },
    Object {
        description: String,
        /// `JSON.stringify` output when the object is JSON-serializable (no cycles).
        json: Option<String>,
    },
}

impl JsValue {
    pub(crate) fn from_v8<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Self {
        if val.is_undefined() {
            return Self::Undefined;
        }
        if val.is_null() {
            return Self::Null;
        }
        if val.is_boolean() {
            return Self::Bool(val.boolean_value(scope));
        }
        if val.is_number() {
            return Self::Number(val.number_value(scope).unwrap_or(f64::NAN));
        }
        if val.is_string() {
            let s = val
                .to_string(scope)
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_default();
            return Self::String(s);
        }

        let description = val
            .to_string(scope)
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();

        if val.is_function() {
            return Self::Function { description };
        }
        if val.is_symbol() {
            return Self::Symbol { description };
        }
        if val.is_big_int() {
            return Self::BigInt { description };
        }

        // Run `JSON.stringify` in an isolated TryCatch so circular structures
        // gracefully yield `json: None` instead of leaking an exception.
        let json = {
            v8::tc_scope!(let json_tc, scope);
            v8::json::stringify(json_tc, val).map(|s| s.to_rust_string_lossy(json_tc))
        };

        Self::Object { description, json }
    }
}

#[cfg(test)]
mod tests {
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, JsRuntime, JsValue};

    #[test]
    fn eval_extracts_typed_js_values_including_circular_objects() {
        let dom = DomHandle::new("<html><body></body></html>", "https://val.test/");
        let mut rt = JsRuntime::new(dom, test_host());

        assert_eq!(rt.eval("undefined").unwrap(), JsValue::Undefined);
        assert_eq!(rt.eval("null").unwrap(), JsValue::Null);
        assert_eq!(rt.eval("true").unwrap(), JsValue::Bool(true));
        assert_eq!(rt.eval("40 + 2").unwrap(), JsValue::Number(42.0));
        assert_eq!(rt.eval("'hello'").unwrap(), JsValue::String("hello".into()));

        match rt.eval("({ a: 1, b: 'x' })").unwrap() {
            JsValue::Object { json, .. } => {
                assert_eq!(json.as_deref(), Some(r#"{"a":1,"b":"x"}"#));
            }
            other => panic!("expected Object, got {other:?}"),
        }

        // Circular object must not throw; `json` gracefully becomes `None`.
        match rt.eval("const c = {}; c.self = c; c").unwrap() {
            JsValue::Object { json, .. } => assert_eq!(json, None),
            other => panic!("expected Object, got {other:?}"),
        }
    }

    #[test]
    fn call_function_on_passes_retained_objects_json_args_and_awaits_promises() {
        let dom = DomHandle::new("<html><body></body></html>", "https://call.test/");
        let mut rt = JsRuntime::new(dom, test_host());

        let (_, obj_id) = rt
            .eval_with_object_id("({ base: 10, add(x) { return this.base + x; } })", true)
            .unwrap();
        let obj_id = obj_id.expect("object handle should be retained");

        let (res, _) = rt
            .call_function_on(
                "async function(obj, n) { return obj.add(n); }",
                None,
                &[
                    crate::JsCallArg::ObjectId(obj_id),
                    crate::JsCallArg::Json("32".into()),
                ],
                true,
                false,
            )
            .unwrap();
        assert_eq!(res, JsValue::Number(42.0));

        rt.release_object(obj_id);
        assert!(rt
            .call_function_on(
                "function() { return this; }",
                Some(obj_id),
                &[],
                false,
                false
            )
            .is_err());
    }
}
