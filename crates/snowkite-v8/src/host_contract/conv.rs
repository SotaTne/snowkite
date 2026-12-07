//! Hook-specific Rust <-> V8 argument and return conversions for [`super::RuntimeHooks`].
//!
//! Scoped strictly to Snowkite's private `bootstrap.ts` hook contract (not a
//! general-purpose JS serializer).

use snowkite_state::StorageKind;

use crate::dom_shim::{JsStorageOp, PageLifecycleEvent};
use crate::error::EvalError;

/// Convert a single Rust hook argument into a `v8::Value` inside an active scope.
pub(crate) trait ToHookArg {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError>;
}

/// Convert a tuple of Rust hook arguments into a stack slice of `v8::Value`
/// with zero heap allocation.
pub(crate) trait ToHookArgs {
    fn with_hook_args<'s, R, F>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        f: F,
    ) -> Result<R, EvalError>
    where
        F: FnOnce(&mut v8::PinScope<'s, '_>, &[v8::Local<'s, v8::Value>]) -> Result<R, EvalError>;
}

/// Convert a `v8::Value` returned by a private runtime hook back into a typed Rust value.
pub(crate) trait FromHookReturn: Sized {
    /// Value returned when the isolate was not booted with `dom-shim` hooks.
    fn default_when_unhooked() -> Self;

    fn from_hook_return<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError>;
}

impl ToHookArg for u32 {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        Ok(v8::Integer::new_from_unsigned(scope, self).into())
    }
}

impl ToHookArg for u16 {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        Ok(v8::Integer::new_from_unsigned(scope, u32::from(self)).into())
    }
}

impl ToHookArg for bool {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        Ok(v8::Boolean::new(scope, self).into())
    }
}

impl ToHookArg for &str {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        v8::String::new(scope, self)
            .map(Into::into)
            .ok_or_else(|| EvalError::message("failed to allocate V8 hook string argument"))
    }
}

impl ToHookArg for &[(String, String)] {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        let len = i32::try_from(self.len())
            .map_err(|_| EvalError::message("hook pair slice exceeds V8 Array length limit"))?;
        let arr = v8::Array::new(scope, len);
        for (idx, (k, v)) in self.iter().enumerate() {
            let pair = v8::Array::new(scope, 2);
            let v8_k = k.as_str().to_hook_arg(scope)?;
            let v8_v = v.as_str().to_hook_arg(scope)?;
            pair.set_index(scope, 0, v8_k);
            pair.set_index(scope, 1, v8_v);
            arr.set_index(scope, idx as u32, pair.into());
        }
        Ok(arr.into())
    }
}

impl ToHookArg for Vec<u8> {
    fn to_hook_arg<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        let len = self.len();
        let store = v8::ArrayBuffer::new_backing_store_from_vec(self).make_shared();
        let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
        v8::Uint8Array::new(scope, ab, 0, len)
            .map(Into::into)
            .ok_or_else(|| EvalError::message("failed to allocate V8 hook Uint8Array"))
    }
}

impl ToHookArgs for () {
    fn with_hook_args<'s, R, F>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        f: F,
    ) -> Result<R, EvalError>
    where
        F: FnOnce(&mut v8::PinScope<'s, '_>, &[v8::Local<'s, v8::Value>]) -> Result<R, EvalError>,
    {
        f(scope, &[])
    }
}

macro_rules! impl_to_hook_args {
    ($($name:ident : $ty:ident),+ $(,)?) => {
        impl<$($ty: ToHookArg),+> ToHookArgs for ($($ty,)+) {
            fn with_hook_args<'s, R, F>(
                self,
                scope: &mut v8::PinScope<'s, '_>,
                f: F,
            ) -> Result<R, EvalError>
            where
                F: FnOnce(&mut v8::PinScope<'s, '_>, &[v8::Local<'s, v8::Value>]) -> Result<R, EvalError>,
            {
                let ($($name,)+) = self;
                let args = [$($name.to_hook_arg(scope)?,)+];
                f(scope, &args)
            }
        }
    };
}

impl_to_hook_args!(a: A);
impl_to_hook_args!(a: A, b: B);
impl_to_hook_args!(a: A, b: B, c: C);
impl_to_hook_args!(a: A, b: B, c: C, d: D);
impl_to_hook_args!(a: A, b: B, c: C, d: D, e: E);
impl_to_hook_args!(a: A, b: B, c: C, d: D, e: E, g: G);

/// Losslessly stringify a V8 value inside an isolated `TryCatch` so a throwing
/// `toString()` or `Symbol` never leaks an exception into the caller's scope.
fn safe_to_rust_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<String> {
    if let Ok(s) = v8::Local::<v8::String>::try_from(val) {
        return Some(s.to_rust_string_lossy(scope));
    }
    v8::tc_scope!(let tc, scope);
    let s = val.to_string(tc)?;
    if tc.has_caught() {
        return None;
    }
    Some(s.to_rust_string_lossy(tc))
}

impl FromHookReturn for () {
    fn default_when_unhooked() -> Self {}

    fn from_hook_return<'s>(
        _scope: &mut v8::PinScope<'s, '_>,
        _val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        Ok(())
    }
}

impl FromHookReturn for Vec<String> {
    fn default_when_unhooked() -> Self {
        Vec::new()
    }

    fn from_hook_return<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let Ok(arr) = v8::Local::<v8::Array>::try_from(val) else {
            return Ok(Vec::new());
        };
        Ok((0..arr.length())
            .filter_map(|i| {
                arr.get_index(scope, i)
                    .and_then(|e| safe_to_rust_string(scope, e))
            })
            .collect())
    }
}

impl FromHookReturn for Vec<JsStorageOp> {
    fn default_when_unhooked() -> Self {
        Vec::new()
    }

    fn from_hook_return<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let Ok(arr) = v8::Local::<v8::Array>::try_from(val) else {
            return Ok(Vec::new());
        };
        let mut ops = Vec::with_capacity(arr.length() as usize);
        for i in 0..arr.length() {
            let Some(tuple) = arr
                .get_index(scope, i)
                .and_then(|entry| v8::Local::<v8::Array>::try_from(entry).ok())
                .filter(|t| t.length() >= 4)
            else {
                continue;
            };
            let [area_str, op_str, key, value]: [String; 4] = std::array::from_fn(|j| {
                tuple
                    .get_index(scope, j as u32)
                    .and_then(|v| safe_to_rust_string(scope, v))
                    .unwrap_or_default()
            });
            let kind = match area_str.as_str() {
                "local" => StorageKind::Local,
                "session" => StorageKind::Session,
                _ => continue,
            };
            match op_str.as_str() {
                "set" => ops.push(JsStorageOp::Set { kind, key, value }),
                "remove" => ops.push(JsStorageOp::Remove { kind, key }),
                "clear" => ops.push(JsStorageOp::Clear { kind }),
                _ => {}
            }
        }
        Ok(ops)
    }
}

impl FromHookReturn for Vec<PageLifecycleEvent> {
    fn default_when_unhooked() -> Self {
        Vec::new()
    }

    fn from_hook_return<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let raw = Vec::<String>::from_hook_return(scope, val)?;
        let mut events = Vec::with_capacity(raw.len());
        for name in raw {
            match name.as_str() {
                "DOMContentLoaded" => events.push(PageLifecycleEvent::DomContentLoaded),
                "load" => events.push(PageLifecycleEvent::Load),
                _ => {}
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, JsRuntime};

    #[test]
    fn from_hook_return_handles_non_arrays_symbols_and_malformed_tuples_safely() {
        let dom = DomHandle::new("<html><body></body></html>", "https://conv.test/");
        let mut rt = JsRuntime::new(dom, test_host());

        rt.with_scope(|tc| {
            let undef = v8::undefined(tc).into();
            assert!(Vec::<String>::from_hook_return(tc, undef)?.is_empty());
            assert!(Vec::<JsStorageOp>::from_hook_return(tc, undef)?.is_empty());
            assert!(Vec::<PageLifecycleEvent>::from_hook_return(tc, undef)?.is_empty());

            // Array containing a valid string and a Symbol (whose toString throws in JS).
            let code = v8::String::new(tc, "['ok', Symbol('skip'), '🐥']").unwrap();
            let arr = v8::Script::compile(tc, code, None)
                .unwrap()
                .run(tc)
                .unwrap();
            let strings = Vec::<String>::from_hook_return(tc, arr)?;
            assert_eq!(strings, vec!["ok".to_string(), "🐥".to_string()]);

            // Empty Vec<u8> and pair slice convert cleanly without throwing.
            let empty_bytes = Vec::<u8>::new().to_hook_arg(tc)?;
            assert!(empty_bytes.is_uint8_array());
            let pairs: Vec<(String, String)> = vec![("k".into(), "v".into())];
            let pair_arr = pairs.as_slice().to_hook_arg(tc)?;
            assert!(pair_arr.is_array());
            Ok(())
        })
        .unwrap();
    }
}
