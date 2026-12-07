//! Typed Rust <-> V8 conversion traits used by [`crate::host_contract::RuntimeHooks`].

use snowkite_state::StorageKind;

use crate::dom_shim::{JsStorageOp, PageLifecycleEvent};
use crate::error::EvalError;

/// Convert a single Rust value into a `v8::Value` inside an active scope.
pub(crate) trait ToV8 {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError>;
}

/// Convert a tuple of Rust arguments into a slice of `v8::Value` and pass it to `f`
/// with zero heap allocation.
pub(crate) trait ToV8Args {
    fn with_v8_args<'s, R, F>(self, scope: &mut v8::PinScope<'s, '_>, f: F) -> Result<R, EvalError>
    where
        F: FnOnce(&mut v8::PinScope<'s, '_>, &[v8::Local<'s, v8::Value>]) -> Result<R, EvalError>;
}

/// Convert a `v8::Value` returned by a runtime hook back into a typed Rust value.
pub(crate) trait FromV8: Sized {
    /// Value returned when the isolate was not booted with `dom-shim` hooks.
    fn default_when_unhooked() -> Self;

    fn from_v8<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError>;
}

impl ToV8 for u32 {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        Ok(v8::Integer::new_from_unsigned(scope, self).into())
    }
}

impl ToV8 for u16 {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        Ok(v8::Integer::new_from_unsigned(scope, u32::from(self)).into())
    }
}

impl ToV8 for bool {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        Ok(v8::Boolean::new(scope, self).into())
    }
}

impl ToV8 for &str {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        v8::String::new(scope, self)
            .map(Into::into)
            .ok_or_else(|| EvalError::message("failed to allocate V8 string argument"))
    }
}

impl ToV8 for &[(String, String)] {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        let arr = v8::Array::new(scope, self.len() as i32);
        for (idx, (k, v)) in self.iter().enumerate() {
            let pair = v8::Array::new(scope, 2);
            let v8_k = k.as_str().to_v8(scope)?;
            let v8_v = v.as_str().to_v8(scope)?;
            pair.set_index(scope, 0, v8_k);
            pair.set_index(scope, 1, v8_v);
            arr.set_index(scope, idx as u32, pair.into());
        }
        Ok(arr.into())
    }
}

impl ToV8 for Vec<u8> {
    fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Value>, EvalError> {
        let len = self.len();
        let store = v8::ArrayBuffer::new_backing_store_from_vec(self).make_shared();
        let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
        v8::Uint8Array::new(scope, ab, 0, len)
            .map(Into::into)
            .ok_or_else(|| EvalError::message("failed to allocate V8 Uint8Array"))
    }
}

impl ToV8Args for () {
    fn with_v8_args<'s, R, F>(self, scope: &mut v8::PinScope<'s, '_>, f: F) -> Result<R, EvalError>
    where
        F: FnOnce(&mut v8::PinScope<'s, '_>, &[v8::Local<'s, v8::Value>]) -> Result<R, EvalError>,
    {
        f(scope, &[])
    }
}

macro_rules! impl_to_v8_args {
    ($($name:ident : $ty:ident),+ $(,)?) => {
        impl<$($ty: ToV8),+> ToV8Args for ($($ty,)+) {
            fn with_v8_args<'s, R, F>(
                self,
                scope: &mut v8::PinScope<'s, '_>,
                f: F,
            ) -> Result<R, EvalError>
            where
                F: FnOnce(&mut v8::PinScope<'s, '_>, &[v8::Local<'s, v8::Value>]) -> Result<R, EvalError>,
            {
                let ($($name,)+) = self;
                let args = [$($name.to_v8(scope)?,)+];
                f(scope, &args)
            }
        }
    };
}

impl_to_v8_args!(a: A);
impl_to_v8_args!(a: A, b: B);
impl_to_v8_args!(a: A, b: B, c: C);
impl_to_v8_args!(a: A, b: B, c: C, d: D);
impl_to_v8_args!(a: A, b: B, c: C, d: D, e: E);
impl_to_v8_args!(a: A, b: B, c: C, d: D, e: E, g: G);

impl FromV8 for () {
    fn default_when_unhooked() -> Self {}

    fn from_v8<'s>(
        _scope: &mut v8::PinScope<'s, '_>,
        _val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        Ok(())
    }
}

impl FromV8 for Vec<String> {
    fn default_when_unhooked() -> Self {
        Vec::new()
    }

    fn from_v8<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let Ok(arr) = v8::Local::<v8::Array>::try_from(val) else {
            return Ok(Vec::new());
        };
        Ok((0..arr.length())
            .filter_map(|i| {
                arr.get_index(scope, i)
                    .and_then(|elem| elem.to_string(scope))
                    .map(|s| s.to_rust_string_lossy(scope))
            })
            .collect())
    }
}

impl FromV8 for Vec<JsStorageOp> {
    fn default_when_unhooked() -> Self {
        Vec::new()
    }

    fn from_v8<'s>(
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
                    .and_then(|v| v.to_string(scope))
                    .map(|s| s.to_rust_string_lossy(scope))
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

impl FromV8 for Vec<PageLifecycleEvent> {
    fn default_when_unhooked() -> Self {
        Vec::new()
    }

    fn from_v8<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        val: v8::Local<'s, v8::Value>,
    ) -> Result<Self, EvalError> {
        let raw = Vec::<String>::from_v8(scope, val)?;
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
