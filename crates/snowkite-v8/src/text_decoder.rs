use std::collections::HashMap;

mod codec;

use self::codec::TextDecoder;
use crate::error::throw_range_error;

pub(crate) enum TextDecodeError {
    InvalidHandle,
    MalformedInput,
    OutputTooLarge,
}

#[derive(Default)]
struct Decoders {
    next_id: u32,
    entries: HashMap<u32, (TextDecoder, v8::Weak<v8::Object>)>,
}

pub(crate) fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    label: &str,
    fatal: bool,
    ignore_bom: bool,
) -> Option<(v8::Local<'s, v8::String>, v8::Local<'s, v8::Object>)> {
    let Some(decoder) = TextDecoder::new(label, fatal, ignore_bom) else {
        throw_range_error(scope, "Unknown or unsupported text encoding");
        return None;
    };
    let encoding = v8::String::new(scope, &decoder.encoding().to_ascii_lowercase())?;

    if scope.get_slot::<Decoders>().is_none() {
        scope.set_slot(Decoders::default());
    }
    let decoders = scope.get_slot_mut::<Decoders>().unwrap();
    let id = decoders.next_id;
    let Some(next_id) = id.checked_add(1) else {
        throw_range_error(scope, "Too many text decoders");
        return None;
    };
    decoders.next_id = next_id;

    let token = v8::Object::new(scope);
    let key = decoder_id_key(scope)?;
    let value = v8::Integer::new_from_unsigned(scope, id);
    if !token.set_private(scope, key, value.into())? {
        return None;
    }
    // Reclaim the native decoder when its private JS handle is collected.
    let handle = v8::Weak::with_finalizer(
        scope,
        token,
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

    Some((encoding, token))
}

fn decoder_id_key<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Private>> {
    let name = v8::String::new(scope, "Snowkite.TextDecoder#id")?;
    Some(v8::Private::for_api(scope, Some(name)))
}

pub(crate) fn decode(
    scope: &mut v8::PinScope<'_, '_>,
    handle: v8::Local<v8::Object>,
    bytes: &[u8],
    stream: bool,
) -> Result<String, TextDecodeError> {
    let id = decoder_id_key(scope)
        .and_then(|key| handle.get_private(scope, key))
        .and_then(|value| v8::Local::<v8::Uint32>::try_from(value).ok())
        .map(|id| id.value())
        .ok_or(TextDecodeError::InvalidHandle)?;
    let (decoder, _) = scope
        .get_slot_mut::<Decoders>()
        .and_then(|decoders| decoders.entries.get_mut(&id))
        .ok_or(TextDecodeError::InvalidHandle)?;
    decoder.decode(bytes, stream)
}

#[cfg(test)]
mod tests {
    use super::Decoders;
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, InitialPageState, JsRuntime};

    #[test]
    fn decoder_state_follows_handle_lifetime_in_v8() {
        let dom = DomHandle::new("", "https://encoding.test/");
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut runtime = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();
        runtime
            .eval_to_string(
                r#"
                const kept = new TextDecoder("shift_jis");
                kept.decode(Uint8Array.of(0x82), {stream: true});
                const other = new TextDecoder();
                other.decode(Uint8Array.of(0xe2, 0x82), {stream: true});
                new TextDecoder().decode(Uint8Array.of(0xe2), {stream: true});
                "#,
            )
            .unwrap();

        runtime
            .with_scope(|scope| {
                scope.low_memory_notification();
                assert_eq!(scope.get_slot::<Decoders>().unwrap().entries.len(), 2);
                Ok(())
            })
            .unwrap();

        let decoded = runtime
            .eval_to_string("kept.decode(Uint8Array.of(0xa0)) + other.decode(Uint8Array.of(0xac))")
            .unwrap();
        assert_eq!(decoded, "あ€");
    }
}
