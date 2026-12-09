use encoding_rs::Encoding;

/// Stateful decoder for the Encoding Standard's TextDecoder API.
pub(super) struct TextDecoder {
    encoding: &'static Encoding,
    decoder: Option<encoding_rs::Decoder>,
    fatal: bool,
    ignore_bom: bool,
}

pub(super) enum TextDecodeError {
    MalformedInput,
    OutputTooLarge,
}

impl TextDecoder {
    pub(super) fn new(label: &str, fatal: bool, ignore_bom: bool) -> Option<Self> {
        Some(Self {
            encoding: Encoding::for_label_no_replacement(label.as_bytes())?,
            decoder: None,
            fatal,
            ignore_bom,
        })
    }

    pub(super) fn encoding(&self) -> &'static str {
        self.encoding.name()
    }

    pub(super) fn decode(&mut self, bytes: &[u8], stream: bool) -> Result<String, TextDecodeError> {
        let mut decoder = self.decoder.take().unwrap_or_else(|| {
            if self.ignore_bom {
                self.encoding.new_decoder_without_bom_handling()
            } else {
                self.encoding.new_decoder_with_bom_removal()
            }
        });

        let result = decode_text(&mut decoder, bytes, !stream, self.fatal);
        if stream && result.is_ok() {
            self.decoder = Some(decoder);
        }
        result
    }
}

fn decode_text(
    decoder: &mut encoding_rs::Decoder,
    bytes: &[u8],
    last: bool,
    fatal: bool,
) -> Result<String, TextDecodeError> {
    use encoding_rs::{CoderResult, DecoderResult};

    let capacity = decoder
        .max_utf8_buffer_length(bytes.len())
        .ok_or(TextDecodeError::OutputTooLarge)?;
    let mut output = String::new();
    output
        .try_reserve_exact(capacity)
        .map_err(|_| TextDecodeError::OutputTooLarge)?;
    if fatal {
        match decoder
            .decode_to_string_without_replacement(bytes, &mut output, last)
            .0
        {
            DecoderResult::InputEmpty => Ok(output),
            DecoderResult::Malformed(..) => Err(TextDecodeError::MalformedInput),
            DecoderResult::OutputFull => Err(TextDecodeError::OutputTooLarge),
        }
    } else {
        match decoder.decode_to_string(bytes, &mut output, last).0 {
            CoderResult::InputEmpty => Ok(output),
            CoderResult::OutputFull => Err(TextDecodeError::OutputTooLarge),
        }
    }
}
