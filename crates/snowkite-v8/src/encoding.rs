//! WHATWG Encoding Standard decoders backing the JS `TextDecoder`.
//!
//! The JS shim cannot implement the legacy multi-byte tables (Big5, EUC-KR, Shift_JIS, ...)
//! cheaply, so it delegates to [`encoding_rs`], the same engine Gecko uses. Decoders are
//! stateful (`stream: true`), so each JS `TextDecoder` owns a handle into a per-isolate
//! [`TextDecoders`] table.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use encoding_rs::{Decoder, DecoderResult, Encoding};

/// Why a decode call produced no string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// `fatal: true` and the input contained a malformed sequence.
    Malformed,
    /// The handle was never created or already freed.
    UnknownHandle,
}

/// Canonical lowercase encoding name for a label (`"latin1"` -> `"windows-1252"`).
///
/// Returns `None` for unknown labels and for the `replacement` encoding,
/// which `TextDecoder` must reject with a `RangeError`.
pub(crate) fn canonical_name(label: &str) -> Option<String> {
    Encoding::for_label_no_replacement(label.as_bytes()).map(|e| e.name().to_ascii_lowercase())
}

struct Slot {
    encoding: &'static Encoding,
    fatal: bool,
    ignore_bom: bool,
    decoder: Decoder,
}

impl Slot {
    fn fresh_decoder(&self) -> Decoder {
        if self.ignore_bom {
            self.encoding.new_decoder_without_bom_handling()
        } else {
            self.encoding.new_decoder_with_bom_removal()
        }
    }
}

/// Isolate-slot handle to the per-isolate [`TextDecoders`] table.
pub(crate) type TextDecoderTable = Rc<RefCell<TextDecoders>>;

/// Live streaming decoders owned by one isolate, keyed by JS-visible handle.
#[derive(Default)]
pub(crate) struct TextDecoders {
    next_id: u32,
    live: HashMap<u32, Slot>,
}

impl TextDecoders {
    /// Create a decoder for `label`; `None` when the label is unsupported.
    pub(crate) fn create(&mut self, label: &str, fatal: bool, ignore_bom: bool) -> Option<u32> {
        let encoding = Encoding::for_label_no_replacement(label.as_bytes())?;
        let mut slot = Slot {
            encoding,
            fatal,
            ignore_bom,
            decoder: encoding.new_decoder_without_bom_handling(),
        };
        slot.decoder = slot.fresh_decoder();
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.live.insert(self.next_id, slot);
        Some(self.next_id)
    }

    /// Decode `bytes`; `last` flushes pending bytes and resets the decoder for reuse.
    pub(crate) fn decode(
        &mut self,
        id: u32,
        bytes: &[u8],
        last: bool,
    ) -> Result<String, DecodeError> {
        let slot = self.live.get_mut(&id).ok_or(DecodeError::UnknownHandle)?;
        let mut out = String::with_capacity(bytes.len() + 16);
        let mut input = bytes;
        let outcome = loop {
            let (result, read) = if slot.fatal {
                slot.decoder
                    .decode_to_string_without_replacement(input, &mut out, last)
            } else {
                let (result, read, _had_errors) =
                    slot.decoder.decode_to_string(input, &mut out, last);
                (
                    match result {
                        encoding_rs::CoderResult::InputEmpty => DecoderResult::InputEmpty,
                        encoding_rs::CoderResult::OutputFull => DecoderResult::OutputFull,
                    },
                    read,
                )
            };
            input = &input[read..];
            match result {
                DecoderResult::InputEmpty => break Ok(()),
                DecoderResult::OutputFull => out.reserve(input.len() * 3 + 16),
                DecoderResult::Malformed(..) => break Err(DecodeError::Malformed),
            }
        };
        // Per spec, the end of a non-streaming call and any fatal error reset decoder state.
        if last || outcome.is_err() {
            slot.decoder = slot.fresh_decoder();
        }
        outcome.map(|()| out)
    }

    pub(crate) fn free(&mut self, id: u32) {
        self.live.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_once(label: &str, fatal: bool, bytes: &[u8]) -> Result<String, DecodeError> {
        let mut t = TextDecoders::default();
        let id = t.create(label, fatal, false).expect("label");
        t.decode(id, bytes, true)
    }

    #[test]
    fn canonicalizes_labels_like_the_standard() {
        assert_eq!(canonical_name(" UTF8 ").as_deref(), Some("utf-8"));
        assert_eq!(canonical_name("latin1").as_deref(), Some("windows-1252"));
        assert_eq!(canonical_name("sjis").as_deref(), Some("shift_jis"));
        assert_eq!(canonical_name("unicodefeff").as_deref(), Some("utf-16le"));
        assert_eq!(
            canonical_name("x-user-defined").as_deref(),
            Some("x-user-defined")
        );
        assert_eq!(
            canonical_name("iso-2022-kr"),
            None,
            "replacement encoding is rejected"
        );
        assert_eq!(canonical_name("nope"), None);
    }

    #[test]
    fn decodes_legacy_multibyte() {
        assert_eq!(
            decode_once("shift_jis", false, &[0x82, 0xa0]).unwrap(),
            "あ"
        );
        assert_eq!(decode_once("euc-kr", false, &[0xb0, 0xa1]).unwrap(), "가");
        assert_eq!(decode_once("big5", false, &[0xa4, 0x40]).unwrap(), "一");
    }

    #[test]
    fn fatal_rejects_malformed_and_replaces_otherwise() {
        assert_eq!(
            decode_once("utf-8", true, &[0xff]),
            Err(DecodeError::Malformed)
        );
        assert_eq!(decode_once("utf-8", false, &[0xff]).unwrap(), "\u{fffd}");
    }

    #[test]
    fn streaming_keeps_partial_sequences_and_bom_rules() {
        let mut t = TextDecoders::default();
        let id = t.create("utf-8", false, false).unwrap();
        assert_eq!(
            t.decode(id, &[0xef, 0xbb, 0xbf, 0xe3, 0x81], false)
                .unwrap(),
            ""
        );
        assert_eq!(t.decode(id, &[0x82], true).unwrap(), "あ");
        // BOM is stripped again after the reset.
        assert_eq!(t.decode(id, &[0xef, 0xbb, 0xbf, b'a'], true).unwrap(), "a");

        let keep = t.create("utf-8", false, true).unwrap();
        assert_eq!(
            t.decode(keep, &[0xef, 0xbb, 0xbf], true).unwrap(),
            "\u{feff}"
        );
    }

    #[test]
    fn freed_handle_is_unknown() {
        let mut t = TextDecoders::default();
        let id = t.create("utf-8", false, false).unwrap();
        t.free(id);
        assert_eq!(t.decode(id, b"a", true), Err(DecodeError::UnknownHandle));
    }
}
