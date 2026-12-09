use std::collections::HashMap;

mod codec;

use self::codec::{TextDecodeError, TextDecoder};

#[derive(Default)]
struct Decoders {
    next_id: u32,
    entries: HashMap<u32, (TextDecoder, v8::Weak<v8::Function>)>,
}

pub(crate) fn cb_create_text_decoder(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(label) = args.get(0).to_string(scope) else {
        return;
    };
    let label = label.to_rust_string_lossy(scope);
    let fatal = args.get(1).boolean_value(scope);
    let ignore_bom = args.get(2).boolean_value(scope);
    let Some(decoder) = TextDecoder::new(&label, fatal, ignore_bom) else {
        throw_range_error(scope, "Unknown or unsupported text encoding");
        return;
    };
    let encoding = decoder.encoding().to_ascii_lowercase();
    let Some(encoding) = v8::String::new(scope, &encoding) else {
        return;
    };

    if scope.get_slot::<Decoders>().is_none() {
        scope.set_slot(Decoders::default());
    }
    let decoders = scope.get_slot_mut::<Decoders>().unwrap();
    let id = decoders.next_id;
    let Some(next_id) = id.checked_add(1) else {
        throw_range_error(scope, "Too many text decoders");
        return;
    };
    decoders.next_id = next_id;

    let data = v8::Integer::new_from_unsigned(scope, id);
    let Some(callback) = v8::Function::builder(cb_decode_text)
        .data(data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    // The JS wrapper keeps the decode callback alive. V8 removes the native state when it dies.
    let handle = v8::Weak::with_finalizer(
        scope,
        callback,
        Box::new(move |isolate| {
            if let Some(decoders) = isolate.get_slot_mut::<Decoders>() {
                decoders.entries.remove(&id);
            }
        }),
    );
    scope
        .get_slot_mut::<Decoders>()
        .unwrap()
        .entries
        .insert(id, (decoder, handle));

    let pair = v8::Array::new_with_elements(scope, &[encoding.into(), callback.into()]);
    rv.set(pair.into());
}

fn cb_decode_text(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let input = args.get(0);
    if !input.is_undefined()
        && !input.is_array_buffer_view()
        && !input.is_array_buffer()
        && !input.is_shared_array_buffer()
    {
        throw_type_error(scope, "Expected an ArrayBuffer or an ArrayBuffer view");
        return;
    }
    let Some(stream) = stream_option(scope, args.get(1)) else {
        return;
    };
    // Options getters may detach the buffer, so copy its current bytes afterward.
    let Some(bytes) = copy_bytes(scope, input, args.get(2)) else {
        return;
    };
    let id = args.data().uint32_value(scope).unwrap();
    let decoders = scope.get_slot_mut::<Decoders>().unwrap();
    let (decoder, _) = decoders.entries.get_mut(&id).unwrap();
    match decoder.decode(&bytes, stream) {
        Ok(text) => match v8::String::new(scope, &text) {
            Some(value) => rv.set(value.into()),
            None => throw_range_error(scope, "Decoded text is too large"),
        },
        Err(TextDecodeError::MalformedInput) => {
            throw_type_error(scope, "The input is invalid for the selected encoding");
        }
        Err(TextDecodeError::OutputTooLarge) => {
            throw_range_error(scope, "Decoded text is too large");
        }
    }
}

fn stream_option(scope: &mut v8::PinScope<'_, '_>, options: v8::Local<v8::Value>) -> Option<bool> {
    if options.is_null_or_undefined() {
        return Some(false);
    }
    let Ok(options) = v8::Local::<v8::Object>::try_from(options) else {
        throw_type_error(scope, "TextDecoder options must be an object");
        return None;
    };
    let key = v8::String::new(scope, "stream")?;
    Some(options.get(scope, key.into())?.boolean_value(scope))
}

fn copy_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    input: v8::Local<v8::Value>,
    view_constructor: v8::Local<v8::Value>,
) -> Option<Vec<u8>> {
    if input.is_undefined()
        || v8::Local::<v8::ArrayBuffer>::try_from(input).is_ok_and(|buffer| buffer.was_detached())
    {
        return Some(Vec::new());
    }
    let view = if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(input) {
        view
    } else {
        // Use the cached Uint8Array constructor for both kinds of buffer. V8's
        // Rust typed-array constructor only accepts a non-shared ArrayBuffer.
        let constructor = v8::Local::<v8::Function>::try_from(view_constructor).ok()?;
        let view = constructor.new_instance(scope, &[input])?;
        v8::Local::<v8::ArrayBufferView>::try_from(v8::Local::<v8::Value>::from(view)).ok()?
    };

    let mut bytes = Vec::new();
    let len = view.byte_length();
    if bytes.try_reserve_exact(len).is_err() {
        throw_range_error(scope, "Text decoder input is too large");
        return None;
    }
    bytes.resize(len, 0);
    let copied = view.copy_contents(&mut bytes);
    bytes.truncate(copied);
    Some(bytes)
}

fn throw_type_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let exception = v8::Exception::type_error(scope, message);
    scope.throw_exception(exception);
}

fn throw_range_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let exception = v8::Exception::range_error(scope, message);
    scope.throw_exception(exception);
}

#[cfg(test)]
mod tests {
    use super::Decoders;
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, InitialPageState, JsRuntime};

    #[test]
    fn decoder_state_follows_callback_lifetime_in_v8() {
        let dom = DomHandle::new("", "https://encoding.test/");
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut runtime = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();
        runtime
            .eval_to_string(
                r#"
                const kept = new TextDecoder("shift_jis");
                kept.decode(Uint8Array.of(0x82), {stream: true});
                new TextDecoder().decode(Uint8Array.of(0xe2), {stream: true});
                "#,
            )
            .unwrap();

        runtime
            .with_scope(|scope| {
                scope.low_memory_notification();
                assert_eq!(scope.get_slot::<Decoders>().unwrap().entries.len(), 1);
                Ok(())
            })
            .unwrap();

        let decoded = runtime
            .eval_to_string("kept.decode(Uint8Array.of(0xa0))")
            .unwrap();
        assert_eq!(decoded, "あ");
    }
}
