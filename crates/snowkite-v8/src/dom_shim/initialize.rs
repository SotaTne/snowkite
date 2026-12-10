//! Prepare the native core as each DOM shim initialization phase begins.

use crate::bridge;
use crate::v8_context::V8Context;
use crate::EvalError;

use super::hooks::{InitHookFunctions, InitHooks, PageHookFunctions, PageInitState};
use super::InitialPageState;

pub(crate) struct DecodedDocument {
    pub html: String,
    pub character_set: String,
    pub decoder_core: Option<v8::Global<v8::Object>>,
}

pub(crate) fn decode_html(
    context: &mut V8Context,
    init: &InitHookFunctions,
    bytes: Vec<u8>,
    content_type: &str,
) -> Result<DecodedDocument, EvalError> {
    // The HTML parser and script scanner each discard the first BOM.
    // Keep it in the decoded text so a following BOM survives.
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(&bytes) {
        let (html, _) = encoding.decode_without_bom_handling(&bytes);
        return Ok(DecodedDocument {
            html: html.into_owned(),
            character_set: encoding.name().to_owned(),
            decoder_core: None,
        });
    }

    let core = context.with_context(|scope| {
        let core = bridge::create_text_decoder_core(scope);
        v8::Global::new(scope, core)
    });
    let decoded = InitHooks::new(context, Some(init)).decode_html(&core, bytes, content_type)?;
    let character_set =
        kitesurf_core::ks_encoding_name(&decoded.charset).unwrap_or_else(|| "UTF-8".into());
    Ok(DecodedDocument {
        html: decoded.html,
        character_set,
        decoder_core: Some(core),
    })
}

pub(crate) fn initialize_page(
    context: &mut V8Context,
    init: InitHookFunctions,
    state: &InitialPageState,
    character_set: &str,
    decoder_core: Option<v8::Global<v8::Object>>,
) -> Result<PageHookFunctions, EvalError> {
    let core = context.with_context(|scope| match decoder_core {
        Some(core) => {
            let object = v8::Local::new(scope, &core);
            bridge::bind_page_core(scope, object);
            core
        }
        None => {
            let object = bridge::create_core_object(scope);
            v8::Global::new(scope, object)
        }
    });
    InitHooks::new(context, Some(&init)).initialize_page(
        &core,
        PageInitState {
            state,
            character_set,
        },
    )
}
