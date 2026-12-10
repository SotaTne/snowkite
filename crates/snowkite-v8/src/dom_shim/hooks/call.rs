use crate::error::extract_exception;
use crate::v8_context::V8Context;
use crate::EvalError;

use super::conv::{FromHookReturn, ToHookArgs};

pub(super) fn hook_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    contract: &str,
    expected: &[&str],
) -> Result<v8::Local<'s, v8::Object>, EvalError> {
    let object = v8::Local::<v8::Object>::try_from(value)
        .map_err(|_| EvalError::message(format!("{contract} must be an object")))?;
    let names = object
        .get_own_property_names(
            scope,
            v8::GetPropertyNamesArgs {
                mode: v8::KeyCollectionMode::OwnOnly,
                property_filter: v8::PropertyFilter::ALL_PROPERTIES,
                ..Default::default()
            },
        )
        .ok_or_else(|| EvalError::message(format!("could not inspect {contract}")))?;
    if names.length() as usize != expected.len() {
        return Err(EvalError::message(format!(
            "{contract} must contain exactly: {}",
            expected.join(", ")
        )));
    }
    Ok(object)
}

pub(super) fn capture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    contract: &str,
    name: &str,
) -> Result<v8::Global<v8::Function>, EvalError> {
    let key = v8::String::new(scope, name)
        .ok_or_else(|| EvalError::message(format!("could not allocate {contract}.{name}")))?;
    if object.has_own_property(scope, key.into()) != Some(true) {
        return Err(EvalError::message(format!("missing {contract}.{name}")));
    }
    let function = object
        .get(scope, key.into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .ok_or_else(|| EvalError::message(format!("{contract}.{name} must be a function")))?;
    Ok(v8::Global::new(scope, function))
}

pub(super) fn invoke<A: ToHookArgs, R: FromHookReturn>(
    context: &mut V8Context,
    receiver: &v8::Global<v8::Object>,
    function: &v8::Global<v8::Function>,
    args: A,
) -> Result<R, EvalError> {
    context.with_scope(|tc| {
        let ret = args.with_hook_args(tc, |scope, args| {
            let receiver = v8::Local::new(scope, receiver);
            let function = v8::Local::new(scope, function);
            Ok(function.call(scope, receiver.into(), args))
        })?;
        let value = ret.ok_or_else(|| extract_exception(tc))?;
        R::from_hook_return(tc, value)
    })
}
