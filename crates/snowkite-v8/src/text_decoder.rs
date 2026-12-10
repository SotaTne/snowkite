//! Encoding Standard label resolution and incremental byte decoding.

use std::collections::HashMap;

use encoding_rs::{CoderResult, DecoderResult, Encoding};

pub(crate) enum DecodeError {
    MalformedInput,
    OutputTooLarge,
}

pub(crate) fn encoding_name(label: &str) -> Option<String> {
    Encoding::for_label_no_replacement(label.as_bytes())
        .map(|encoding| encoding.name().to_ascii_lowercase())
}

pub(crate) type TextDecoderStreams = HashMap<u32, Decoder>;

pub(crate) struct Decoder(encoding_rs::Decoder);

impl Decoder {
    pub(crate) fn new(label: &str, ignore_bom: bool) -> Option<Self> {
        let encoding = Encoding::for_label_no_replacement(label.as_bytes())?;
        let decoder = if ignore_bom {
            encoding.new_decoder_without_bom_handling()
        } else {
            encoding.new_decoder_with_bom_removal()
        };
        Some(Self(decoder))
    }

    pub(crate) fn decode(
        &mut self,
        bytes: &[u8],
        last: bool,
        fatal: bool,
    ) -> Result<String, DecodeError> {
        let capacity = self
            .0
            .max_utf8_buffer_length(bytes.len())
            .ok_or(DecodeError::OutputTooLarge)?;
        let mut text = String::new();
        text.try_reserve_exact(capacity)
            .map_err(|_| DecodeError::OutputTooLarge)?;

        if fatal {
            match self
                .0
                .decode_to_string_without_replacement(bytes, &mut text, last)
                .0
            {
                DecoderResult::InputEmpty => Ok(text),
                DecoderResult::Malformed(..) => Err(DecodeError::MalformedInput),
                DecoderResult::OutputFull => Err(DecodeError::OutputTooLarge),
            }
        } else {
            match self.0.decode_to_string(bytes, &mut text, last).0 {
                CoderResult::InputEmpty => Ok(text),
                CoderResult::OutputFull => Err(DecodeError::OutputTooLarge),
            }
        }
    }
}
