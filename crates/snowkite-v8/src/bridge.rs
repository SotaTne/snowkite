use std::collections::HashMap;
use std::rc::Rc;

use kitesurf_core::DomHandle;

use crate::host_callbacks::HostCallbacksHandle;
use crate::text_decoder::{self, DecodeError, TextDecoderStreams};
use crate::value::JsValue;

#[derive(Default)]
struct TextDecoderState {
    streams: TextDecoderStreams,
    owners: HashMap<u32, v8::Weak<v8::Object>>,
}

/// Return this isolate's decoder state, creating it on first use.
fn text_decoder_state(isolate: &mut v8::Isolate) -> &mut TextDecoderState {
    if isolate.get_slot::<TextDecoderState>().is_none() {
        isolate.set_slot(TextDecoderState::default());
    }
    isolate
        .get_slot_mut::<TextDecoderState>()
        .expect("decoder state was just inserted")
}

mod conv;
mod documents;

pub(crate) use documents::DomRegistryHandle;

use conv::{CoreArgs, FromCoreCall, IntoJsValue};

/// Declare the functions of the private `core` object that JavaScript calls.
///
/// Each block generates one function that adds its entries to a `core`
/// object, always with this signature:
///
/// ```ignore
/// fn bind_xxx<'s>(scope: &mut v8::PinScope<'s, '_>, core: v8::Local<'s, v8::Object>)
/// ```
///
/// An entry is either a typed function or an existing V8 callback:
///
/// ```ignore
/// "parentId" => |dom: Rc<DomHandle>, node_id: u32| -> i32 {
///     dom.parent_id(node_id)
/// };
/// "decodeText" => cb_decode_text;
/// ```
///
/// Each parameter of a typed function is read by its [`FromCoreCall`]
/// implementation in `conv.rs`: `Rc<DomHandle>` is the document `this`
/// names, while `u32` and `String` take the next JavaScript argument from
/// [`CoreArgs`] and convert it with `FromJsValue`, so JavaScript arguments
/// are numbered left to right. The result becomes a JavaScript value through
/// [`IntoJsValue`]. If a parameter cannot be read, as when `this` names no
/// document, the function throws and its body does not run. The `parentId`
/// entry above expands to the same code as a hand-written callback:
///
/// ```ignore
/// fn callback(scope: &mut v8::PinScope<'_, '_>, args: v8::FunctionCallbackArguments<'_>, mut rv: v8::ReturnValue<'_>) {
///     let mut core_args = CoreArgs::new(&args);
///     let Some(dom) = <Rc<DomHandle> as FromCoreCall>::from_core_call(scope, &mut core_args) else {
///         return; // `this` names no document: a TypeError is thrown
///     };
///     let Some(node_id) = <u32 as FromCoreCall>::from_core_call(scope, &mut core_args) else {
///         return;
///     };
///     let result: i32 = { dom.parent_id(node_id) };
///     rv.set(IntoJsValue::into_js(result, scope)); // v8::Integer::new(..)
/// }
/// bind_fn(scope, core, "parentId", callback);
/// ```
///
/// Use a V8 callback for functions that need the scope or raw JavaScript
/// values, such as variadic arguments or JS objects.
macro_rules! declare_core {
    (
        $(#[$meta:meta])*
        $vis:vis fn $name:ident { $($entries:tt)* }
    ) => {
        $(#[$meta])*
        $vis fn $name<'s>(scope: &mut v8::PinScope<'s, '_>, core: v8::Local<'s, v8::Object>) {
            declare_core!(@bind scope, core; $($entries)*);
        }
    };
    (@bind $scope:ident, $core:ident;) => {};
    (
        @bind $scope:ident, $core:ident;
        $js_name:literal => |$($arg:ident: $ty:ty),* $(,)?| $(-> $ret:ty)? $body:block;
        $($rest:tt)*
    ) => {
        {
            #[allow(unused_variables, unused_mut)]
            fn callback(
                scope: &mut v8::PinScope<'_, '_>,
                args: v8::FunctionCallbackArguments<'_>,
                mut rv: v8::ReturnValue<'_>,
            ) {
                let mut core_args = CoreArgs::new(&args);
                $(
                    let Some($arg) = <$ty as FromCoreCall>::from_core_call(scope, &mut core_args) else {
                        return;
                    };
                )*
                let result $(: $ret)? = $body;
                rv.set(IntoJsValue::into_js(result, scope));
            }
            bind_fn($scope, $core, $js_name, callback);
        }
        declare_core!(@bind $scope, $core; $($rest)*);
    };
    (
        @bind $scope:ident, $core:ident;
        $js_name:literal => $callback:path;
        $($rest:tt)*
    ) => {
        bind_fn($scope, $core, $js_name, $callback);
        declare_core!(@bind $scope, $core; $($rest)*);
    };
}

declare_core! {
    /// Functions usable before a DOM exists, while `decodeHtml` runs.
    /// None of them reads a document.
    fn bind_decoder_core {
        "textEncodingName" => cb_text_encoding_name;
        "decodeText" => cb_decode_text;
    }
}

declare_core! {
    /// The methods of the `DomHandle` class. Each works on the document its
    /// `this` names.
    fn bind_document_methods {
        "free" => cb_free;

        // Tree metadata & reads
        "documentNodeId" => |dom: Rc<DomHandle>| -> u32 { dom.document_node_id() };
        "baseEpoch" => |dom: Rc<DomHandle>| -> f64 { dom.base_epoch() };
        "title" => |dom: Rc<DomHandle>| -> String { dom.title() };
        "baseUrl" => |dom: Rc<DomHandle>| -> String { dom.base_url() };
        "nodeInfo" => cb_node_info;
        "nodeIdentity" => cb_node_identity;
        "attributeList" => cb_attribute_list;
        "idAttribute" => cb_id_attribute;
        "parentId" => |dom: Rc<DomHandle>, node_id: u32| -> i32 { dom.parent_id(node_id) };
        "childIds" => |dom: Rc<DomHandle>, node_id: u32| -> Vec<u32> { dom.child_ids(node_id) };
        "childCount" => |dom: Rc<DomHandle>, node_id: u32| -> u32 { dom.child_count(node_id) };
        "childIdAt" => |dom: Rc<DomHandle>, node_id: u32, index: u32| -> i32 {
            dom.child_id_at(node_id, index)
        };
        "descendantsOf" => cb_descendants_of;
        "isInclusiveAncestor" => |dom: Rc<DomHandle>, ancestor: u32, node: u32| -> bool {
            dom.is_inclusive_ancestor(ancestor, node)
        };

        // Selectors & queries
        "getElementById" => |dom: Rc<DomHandle>, id: String| -> i32 { dom.get_element_by_id(&id) };
        "querySelector" => cb_query_selector;
        "querySelectorAll" => cb_query_selector_all;
        "querySelectorAllInSubtree" => cb_query_selector_all_in_subtree;
        "matchesInSubtree" => cb_matches_in_subtree;
        "closestInTree" => cb_closest_in_tree;

        // Mutations & serialization
        "createElement" => |dom: Rc<DomHandle>, tag: String| -> u32 { dom.create_element(&tag) };
        "createElementNS" => cb_create_element_ns;
        "createTextNode" => |dom: Rc<DomHandle>, text: String| -> u32 { dom.create_text_node(&text) };
        "createComment" => |dom: Rc<DomHandle>, text: String| -> u32 { dom.create_comment(&text) };
        "setCommentData" => cb_set_comment_data;
        "deepCloneNode" => cb_deep_clone_node;
        "appendChildNode" => |dom: Rc<DomHandle>, parent: u32, child: u32| -> bool {
            dom.append_child_node(parent, child)
        };
        "insertBeforeNode" => cb_insert_before_node;
        "replaceChildNode" => cb_replace_child_node;
        "removeNode" => |dom: Rc<DomHandle>, node_id: u32| -> bool { dom.remove_node(node_id) };
        "dropNode" => |dom: Rc<DomHandle>, node_id: u32| -> bool { dom.drop_node(node_id) };
        "setTemplateContents" => |dom: Rc<DomHandle>, template_id: u32, contents_id: u32| -> bool {
            dom.set_template_contents(template_id, contents_id)
        };
        "setAttribute" => |dom: Rc<DomHandle>, node_id: u32, name: String, value: String| -> bool {
            dom.set_attribute(node_id, &name, &value)
        };
        "removeAttribute" => |dom: Rc<DomHandle>, node_id: u32, name: String| -> bool {
            dom.remove_attribute(node_id, &name)
        };
        "setNodeText" => |dom: Rc<DomHandle>, node_id: u32, text: String| -> bool {
            dom.set_node_text(node_id, &text)
        };
        "textContent" => |dom: Rc<DomHandle>, node_id: u32| -> String { dom.text_content(node_id) };
        "outerHTML" => cb_outer_html;
        "outerHtml" => cb_outer_html;
        "innerHTML" => cb_inner_html;
        "innerHtml" => cb_inner_html;
        "serializeXml" => cb_serialize_xml;
        "applyOps" => cb_apply_ops;

        // Shadow DOM & detached roots
        "attachShadow" => cb_attach_shadow;
        "shadowRootId" => |dom: Rc<DomHandle>, host_id: u32| -> i32 { dom.shadow_root_id(host_id) };
        "shadowHostId" => cb_shadow_host_id;
        "containingShadowRootId" => cb_containing_shadow_root_id;
        "assignedSlotOf" => cb_assigned_slot_of;
        "assignedNodesOf" => cb_assigned_nodes_of;
        "detachedRoots" => cb_detached_roots;

        // Style & layout
        "layoutMode" => cb_layout_mode;
        "viewportSize" => cb_viewport_size;
        "matchMedia" => |dom: Rc<DomHandle>, query: String| -> bool { dom.match_media(&query) };
        "computedStyle" => cb_computed_style;
        "computedStyleValue" => cb_computed_style_value;

        // Web Animations
        "waapiSetEffect" => |
            dom: Rc<DomHandle>,
            id: u32,
            node_id: u32,
            keyframes_json: String,
            timing: Vec<f64>,
            easing: String,
        | -> Result<(), String> {
            dom.waapi_set_effect_native(id, node_id, &keyframes_json, &timing, &easing)
        };
        "waapiSetPlayback" => |
            dom: Rc<DomHandle>,
            id: u32,
            start_epoch_ms: Option<f64>,
            hold_ms: Option<f64>,
            rate: f64,
        | {
            dom.waapi_set_playback(id, start_epoch_ms, hold_ms, rate)
        };
        "waapiComputedTiming" => |
            dom: Rc<DomHandle>,
            timing: Vec<f64>,
            easing: String,
            local_time: Option<f64>,
            rate: f64,
        | -> Result<Vec<f64>, String> {
            dom.waapi_computed_timing_native(&timing, &easing, local_time, rate)
        };
        "waapiRemove" => |dom: Rc<DomHandle>, id: u32| { dom.waapi_remove(id) };

        // Resources
        "pumpResourceMessages" => cb_pump_resource_messages;
    }
}

declare_core! {
    /// Functions added to the same `core` when `initializePage` builds the
    /// page. None of them reads a document.
    fn bind_page_core {
        "getInlinePropertyValue" => |css: String, property: String| -> String {
            kitesurf_core::get_inline_property_value(&css, &property)
        };
        "percentEncodeAfterEncoding" => cb_percent_encode_after_encoding;
        "scheduleTimer" => cb_schedule_timer;
        "clearTimer" => cb_clear_timer;
        "enqueueFetch" => cb_enqueue_fetch;
        "consoleCall" => cb_console_call;
    }
}

/// Create the private `core` with the decoder functions.
///
/// `core` is a `DomHandle` object whose prototype chain is
///
/// ```text
/// core → functions object → DomHandle.prototype
/// ```
///
/// The functions object holds the decoder functions and, from
/// [`add_page_core`], the host functions. `DomHandle.prototype` holds the
/// document methods, so `core.constructor` is the `DomHandle` class, and
/// `new core.constructor(html, baseUrl)` parses another document, as the DOM
/// shim's `DOMParser` does.
///
/// The functions live on prototypes, as a wasm-bindgen class's methods do.
/// The DOM shim relies on this: `installDetachedWrapperHooks` reads each
/// method from the prototype of `core` and shadows it with an own property.
///
/// Until [`add_page_core`] runs, `core` names no document and its document
/// methods throw a `TypeError`.
pub(crate) fn create_core<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let (class, core) = documents::create_class(scope);
    let key = v8::String::new(scope, "prototype").unwrap();
    let class_prototype = class
        .get(scope, key.into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .expect("a class has a prototype object");
    bind_document_methods(scope, class_prototype);

    let functions = v8::Object::new(scope);
    functions.set_prototype(scope, class_prototype.into());
    bind_decoder_core(scope, functions);
    core.set_prototype(scope, functions.into());
    core
}

/// Add the host functions to a `core` from [`create_core`] and make it name
/// the page document.
pub(crate) fn add_page_core<'s>(scope: &mut v8::PinScope<'s, '_>, core: v8::Local<'s, v8::Object>) {
    let functions = core
        .get_prototype(scope)
        .and_then(|prototype| v8::Local::<v8::Object>::try_from(prototype).ok())
        .expect("core must come from create_core");
    bind_page_core(scope, functions);
    documents::attach_page(scope, core);
}

fn bind_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let func = v8::Function::builder(callback)
        .build(scope)
        .expect("failed to build V8 host function");
    let key = v8::String::new(scope, name).unwrap();
    target.set(scope, key.into(), func.into());
}

fn host_from_scope(scope: &v8::PinScope<'_, '_>) -> HostCallbacksHandle {
    Rc::clone(
        scope
            .get_slot::<HostCallbacksHandle>()
            .expect("missing HostCallbacksHandle isolate slot"),
    )
}

fn cb_schedule_timer(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let host = host_from_scope(scope);
    let delay = args.get(0).number_value(scope).unwrap_or(0.0);
    let repeat = args.get(1).boolean_value(scope);
    let id = host.borrow_mut().schedule_timer(delay, repeat);
    rv.set(v8::Integer::new_from_unsigned(scope, id).into());
}

fn cb_clear_timer(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let host = host_from_scope(scope);
    if let Some(id) = args.get(0).uint32_value(scope) {
        host.borrow_mut().clear_timer(id);
    }
}

fn cb_enqueue_fetch(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let host = host_from_scope(scope);
    let url = arg_string(scope, &args, 0);
    let method = arg_string(scope, &args, 1);
    let headers = arg_string_pairs(scope, &args, 2);
    let body = arg_opt_bytes(scope, &args, 3);
    let destination = if args.get(4).is_true() {
        crate::FetchDestination::Iframe
    } else {
        crate::FetchDestination::Fetch
    };
    let id = host
        .borrow_mut()
        .enqueue_fetch(destination, url, method, headers, body);
    rv.set(v8::Integer::new_from_unsigned(scope, id).into());
}

fn cb_console_call<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: v8::FunctionCallbackArguments<'a>,
    _rv: v8::ReturnValue,
) {
    let host = host_from_scope(scope);
    let kind = arg_string(scope, &args, 0);
    let len = args.length();
    let mut values = Vec::with_capacity((len.saturating_sub(1)) as usize);
    for i in 1..len {
        values.push(JsValue::from_v8(scope, args.get(i)));
    }
    host.borrow_mut().console_call(kind, values);
}

fn arg_string_pairs(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    idx: i32,
) -> Vec<(String, String)> {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.get(idx)) else {
        return Vec::new();
    };
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let Some(entry) = arr.get_index(scope, i) else {
            continue;
        };
        let Ok(pair) = v8::Local::<v8::Array>::try_from(entry) else {
            continue;
        };
        if pair.length() < 2 {
            continue;
        }
        let k = pair
            .get_index(scope, 0)
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let v = pair
            .get_index(scope, 1)
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        out.push((k, v));
    }
    out
}

fn arg_opt_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    idx: i32,
) -> Option<Vec<u8>> {
    let val = args.get(idx);
    if val.is_null_or_undefined() {
        return None;
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        let mut buf = vec![0u8; view.byte_length()];
        let copied = view.copy_contents(&mut buf);
        buf.truncate(copied);
        return Some(buf);
    }
    val.to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope).into_bytes())
}

fn arg_string(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    idx: i32,
) -> String {
    string_from_value(scope, args.get(idx))
}

/// `ToString`, or `""` if the conversion throws.
fn string_from_value(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> String {
    value
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default()
}

fn arg_u32(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    idx: i32,
) -> u32 {
    u32_from_value(scope, args.get(idx))
}

/// `ToUint32`, or `0` if the conversion throws.
fn u32_from_value(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> u32 {
    value.uint32_value(scope).unwrap_or(0)
}

fn arg_u32_vec(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    idx: i32,
) -> Vec<u32> {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.get(idx)) else {
        return Vec::new();
    };
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        if let Some(v) = arr.get_index(scope, i) {
            out.push(v.uint32_value(scope).unwrap_or(0));
        }
    }
    out
}

fn set_string(scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>, value: &str) {
    if let Some(val) = v8::String::new(scope, value) {
        rv.set(val.into());
    }
}

fn set_u32_array(scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>, values: &[u32]) {
    rv.set(u32_array(scope, values).into());
}

fn u32_array<'s>(scope: &mut v8::PinScope<'s, '_>, values: &[u32]) -> v8::Local<'s, v8::Array> {
    let arr = v8::Array::new(scope, values.len() as i32);
    for (i, &v) in values.iter().enumerate() {
        let num = v8::Integer::new_from_unsigned(scope, v);
        arr.set_index(scope, i as u32, num.into());
    }
    arr
}

fn set_i32_array(scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>, values: &[i32]) {
    let arr = v8::Array::new(scope, values.len() as i32);
    for (i, &v) in values.iter().enumerate() {
        let num = v8::Integer::new(scope, v);
        arr.set_index(scope, i as u32, num.into());
    }
    rv.set(arr.into());
}

fn throw_error(scope: &mut v8::PinScope<'_, '_>, msg: &str) {
    if let Some(text) = v8::String::new(scope, msg) {
        let err = v8::Exception::error(scope, text);
        scope.throw_exception(err);
    }
}

fn set_json_result(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_>,
    res: Result<Option<String>, String>,
) {
    match res {
        Ok(Some(json)) => {
            let Some(json_str) = v8::String::new(scope, &json) else {
                rv.set_null();
                return;
            };
            match v8::json::parse(scope, json_str) {
                Some(val) => rv.set(val),
                None => rv.set_null(),
            }
        }
        Ok(None) => rv.set_null(),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_node_info(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    set_json_result(scope, &mut rv, dom.node_info_json(node_id));
}

fn cb_node_identity(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    set_json_result(scope, &mut rv, dom.node_identity_json(node_id));
}

fn cb_attribute_list(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    set_json_result(scope, &mut rv, dom.attribute_list_json(node_id));
}

fn cb_id_attribute(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    match dom.id_attribute(node_id) {
        Some(id) => set_string(scope, &mut rv, &id),
        None => rv.set_undefined(),
    }
}

fn cb_descendants_of(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let ids = dom.descendants_of(node_id);
    set_u32_array(scope, &mut rv, &ids);
}

fn cb_query_selector(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let sel = arg_string(scope, &args, 0);
    match dom.query_selector_native(&sel) {
        Ok(id) => rv.set_int32(id),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_query_selector_all(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let sel = arg_string(scope, &args, 0);
    match dom.query_selector_all_native(&sel) {
        Ok(ids) => set_i32_array(scope, &mut rv, &ids),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_query_selector_all_in_subtree(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let root_id = arg_u32(scope, &args, 0);
    let sel = arg_string(scope, &args, 1);
    match dom.query_selector_all_in_subtree_native(root_id, &sel) {
        Ok(ids) => set_i32_array(scope, &mut rv, &ids),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_matches_in_subtree(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let sel = arg_string(scope, &args, 1);
    match dom.matches_in_subtree_native(node_id, &sel) {
        Ok(matched) => rv.set_bool(matched),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_closest_in_tree(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let sel = arg_string(scope, &args, 1);
    match dom.closest_in_tree_native(node_id, &sel) {
        Ok(id) => rv.set_int32(id),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_create_element_ns(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let ns = arg_string(scope, &args, 0);
    let qname = arg_string(scope, &args, 1);
    rv.set_uint32(dom.create_element_ns(&ns, &qname));
}

fn cb_set_comment_data(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let text = arg_string(scope, &args, 1);
    rv.set_bool(dom.set_comment_data(node_id, &text));
}

fn cb_deep_clone_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    rv.set_uint32(dom.deep_clone_node(node_id));
}

fn cb_insert_before_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let parent = arg_u32(scope, &args, 0);
    let new_child = arg_u32(scope, &args, 1);
    let ref_child = arg_u32(scope, &args, 2);
    rv.set_bool(dom.insert_before_node(parent, new_child, ref_child));
}

fn cb_replace_child_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let new_child = arg_u32(scope, &args, 0);
    let old_child = arg_u32(scope, &args, 1);
    rv.set_bool(dom.replace_child_node(new_child, old_child));
}

fn cb_outer_html(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let html = dom.outer_html(node_id);
    set_string(scope, &mut rv, &html);
}

fn cb_inner_html(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let html = dom.inner_html(node_id);
    set_string(scope, &mut rv, &html);
}

fn cb_serialize_xml(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let scripted_names = arg_string(scope, &args, 1);
    let xml = dom.serialize_xml(node_id, &scripted_names);
    set_string(scope, &mut rv, &xml);
}

fn cb_attach_shadow(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let host_id = arg_u32(scope, &args, 0);
    let mode = arg_string(scope, &args, 1);
    rv.set_int32(dom.attach_shadow(host_id, &mode));
}

fn cb_shadow_host_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.shadow_host_id(node_id));
}

fn cb_containing_shadow_root_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.containing_shadow_root_id(node_id));
}

fn cb_assigned_slot_of(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.assigned_slot_of(node_id));
}

fn cb_assigned_nodes_of(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let slot_id = arg_u32(scope, &args, 0);
    let ids = dom.assigned_nodes_of(slot_id);
    set_u32_array(scope, &mut rv, &ids);
}

fn cb_detached_roots(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let ids = arg_u32_vec(scope, &args, 0);
    let roots = dom.detached_roots(ids);
    set_i32_array(scope, &mut rv, &roots);
}

fn cb_layout_mode(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    set_string(scope, &mut rv, &dom.layout_mode_str());
}

fn cb_viewport_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let size = dom.viewport_size();
    set_u32_array(scope, &mut rv, &size);
}

fn cb_computed_style(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let pseudo = v8::Local::<v8::String>::try_from(args.get(1))
        .ok()
        .map(|pseudo| pseudo.to_rust_string_lossy(scope));
    set_json_result(
        scope,
        &mut rv,
        dom.computed_style_json(node_id, pseudo.as_deref()),
    );
}

fn cb_computed_style_value(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let node_id = arg_u32(scope, &args, 0);
    let property = arg_string(scope, &args, 1);
    match dom.computed_style_value(node_id, &property) {
        Some(value) => set_string(scope, &mut rv, &value),
        None => rv.set_null(),
    }
}

fn cb_percent_encode_after_encoding(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let encoding = arg_string(scope, &args, 0);
    let input = arg_string(scope, &args, 1);
    let set = u8::try_from(arg_u32(scope, &args, 2)).unwrap_or_default();
    let space_as_plus = args.get(3).boolean_value(scope);
    let encoded =
        kitesurf_core::ks_percent_encode_after_encoding(&encoding, &input, set, space_as_plus);
    set_string(scope, &mut rv, &encoded);
}

fn cb_text_encoding_name(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let label = arg_string(scope, &args, 0);
    if let Some(encoding) = text_decoder::encoding_name(&label) {
        set_string(scope, &mut rv, &encoding);
    } else {
        rv.set_null();
    }
}

fn cb_decode_text(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let (Ok(owner), Ok(id)) = (
        v8::Local::<v8::Object>::try_from(args.get(0)),
        v8::Local::<v8::Uint32>::try_from(args.get(1)),
    ) else {
        throw_type_error(scope, "Invalid TextDecoder instance");
        return;
    };
    let id = id.value();
    let fatal = args.get(3).boolean_value(scope);
    let ignore_bom = args.get(4).boolean_value(scope);
    let input = args.get(5);
    if !input.is_undefined()
        && !input.is_array_buffer_view()
        && !input.is_array_buffer()
        && !input.is_shared_array_buffer()
    {
        throw_type_error(scope, "Expected a buffer or a buffer view");
        return;
    }
    let Some(stream) = text_decoder_stream_option(scope, args.get(6)) else {
        return;
    };
    // Read the bytes after option getters run, as they may detach the buffer.
    let Some(bytes) = text_decoder_bytes(scope, input, args.get(7)) else {
        return;
    };

    let state = text_decoder_state(scope);
    let active = state.streams.remove(&id);
    let lifetime = state.owners.remove(&id);
    let mut decoder = match active {
        Some(decoder) => decoder,
        None => {
            let label = arg_string(scope, &args, 2);
            let Some(decoder) = text_decoder::Decoder::new(&label, ignore_bom) else {
                throw_range_error(scope, "Unknown or unsupported text encoding");
                return;
            };
            decoder
        }
    };
    let result = decoder.decode(&bytes, !stream, fatal);

    // A fatal error resets the stream, including any BOM or shift state.
    // Tie an open stream to the lifetime of the public JS instance.
    if stream && result.is_ok() {
        let lifetime = lifetime.unwrap_or_else(|| {
            v8::Weak::with_finalizer(
                scope,
                owner,
                Box::new(move |isolate| {
                    if let Some(state) = isolate.get_slot_mut::<TextDecoderState>() {
                        state.streams.remove(&id);
                        state.owners.remove(&id);
                    }
                }),
            )
        });
        let state = text_decoder_state(scope);
        state.streams.insert(id, decoder);
        state.owners.insert(id, lifetime);
    }

    match result {
        Ok(text) => {
            if let Some(text) = v8::String::new(scope, &text) {
                rv.set(text.into());
            } else {
                throw_range_error(scope, "Decoded text is too large");
            }
        }
        Err(DecodeError::MalformedInput) => {
            throw_type_error(scope, "The input is invalid for the selected encoding");
        }
        Err(DecodeError::OutputTooLarge) => {
            throw_range_error(scope, "Decoded text is too large");
        }
    }
}

fn text_decoder_stream_option(
    scope: &mut v8::PinScope<'_, '_>,
    options: v8::Local<v8::Value>,
) -> Option<bool> {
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

fn text_decoder_bytes(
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
        // The Rust typed-array constructor only accepts non-shared buffers.
        let constructor = v8::Local::<v8::Function>::try_from(view_constructor).ok()?;
        let view = constructor.new_instance(scope, &[input])?;
        v8::Local::<v8::ArrayBufferView>::try_from(v8::Local::<v8::Value>::from(view)).ok()?
    };
    let mut bytes = Vec::new();
    let len = view.byte_length();
    if bytes.try_reserve_exact(len).is_err() {
        throw_range_error(scope, "TextDecoder input is too large");
        return None;
    }
    bytes.resize(len, 0);
    let copied = view.copy_contents(&mut bytes);
    bytes.truncate(copied);
    Some(bytes)
}

fn throw_type_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    if let Some(message) = v8::String::new(scope, message) {
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
    }
}

fn throw_range_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    if let Some(message) = v8::String::new(scope, message) {
        let error = v8::Exception::range_error(scope, message);
        scope.throw_exception(error);
    }
}

/// wasm-bindgen's `free`. The document is released once nothing reaches its
/// handle, so this does nothing.
fn cb_free(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_>,
) {
}

fn cb_pump_resource_messages(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    dom.pump_resource_messages();
}

fn cb_apply_ops(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(dom) = documents::document_of(scope, args.this()) else {
        return;
    };
    let json = arg_string(scope, &args, 0);
    match dom.apply_ops(&json) {
        Ok(applied) => rv.set_uint32(applied),
        Err(_) => {
            if let Some(msg) = v8::String::new(scope, "applyOps failed") {
                let err = v8::Exception::type_error(scope, msg);
                scope.throw_exception(err);
            }
        }
    }
}

#[cfg(test)]
fn test_runtime(dom: DomHandle) -> crate::JsRuntime<Rc<DomHandle>> {
    use crate::snapshot_gate::SnapshotKey;
    use crate::v8_context::V8Context;
    crate::JsRuntime::bind(
        V8Context::new(v8::CreateParams::default(), SnapshotKey::Default),
        crate::host_callbacks::test_host(),
        |context| {
            let dom = Rc::new(dom);
            context.set_slot(DomRegistryHandle::new(&dom));
            Ok(dom)
        },
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::{add_page_core, create_core, DomRegistryHandle, TextDecoderState};
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, InitialPageState, JsRuntime};

    #[test]
    fn plain_runtime_has_no_document_registry() {
        let mut runtime = JsRuntime::new(test_host());
        runtime
            .with_scope(|scope| {
                assert!(scope.get_slot::<DomRegistryHandle>().is_none());
                Ok(())
            })
            .unwrap();
    }

    /// Call `function_source` with a fresh private core, as `initializePage` receives it.
    fn call_with_core<B>(rt: &mut JsRuntime<B>, function_source: &str) -> String {
        rt.with_scope(|scope| {
            let core = create_core(scope);
            add_page_core(scope, core);
            let source = v8::String::new(scope, function_source).unwrap();
            let function = v8::Script::compile(scope, source, None)
                .and_then(|script| script.run(scope))
                .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
                .expect("test source must evaluate to a function");
            let receiver = v8::undefined(scope).into();
            let result = function
                .call(scope, receiver, &[core.into()])
                .expect("core call must not throw");
            Ok(result.to_rust_string_lossy(scope))
        })
        .unwrap()
    }

    /// The number of documents the runtime's registry holds.
    fn document_count<B>(rt: &mut JsRuntime<B>) -> usize {
        rt.with_scope(|scope| Ok(scope.get_slot::<DomRegistryHandle>().unwrap().len()))
            .unwrap()
    }

    #[test]
    fn a_handle_from_the_core_constructor_parses_its_own_document() {
        let dom = DomHandle::new(r#"<p id="page"></p>"#, "https://example.com/");
        let mut rt = crate::bridge::test_runtime(dom);

        // The same call as `DomHandleCtor` in the DOM shim's `DOMParser`.
        let result = call_with_core(
            &mut rt,
            r#"(core) => {
                const parsed = new core.constructor('<p id="parsed"></p>', "https://example.com/");
                return [
                    core.constructor.name,
                    parsed instanceof core.constructor,
                    core.getElementById("page") >= 0,
                    core.getElementById("parsed"),
                    parsed.getElementById("parsed") >= 0,
                    parsed.getElementById("page"),
                ].join(",");
            }"#,
        );

        assert_eq!(result, "DomHandle,true,true,-1,true,-1");
    }

    #[test]
    fn a_document_method_throws_a_type_error_without_a_handle_as_this() {
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = crate::bridge::test_runtime(dom);

        let result = call_with_core(
            &mut rt,
            r#"(core) => {
                const attempt = (f) => {
                    try { f(); return "no error"; }
                    catch (e) { return `${e.constructor.name}: ${e.message}`; }
                };
                const DomHandle = core.constructor;
                const detached = core.documentNodeId;
                return [
                    attempt(() => detached()),
                    attempt(() => DomHandle.prototype.documentNodeId.call({})),
                    attempt(() => DomHandle("<p></p>", "https://example.com/")),
                    typeof core.documentNodeId.call(core),
                ].join("|");
            }"#,
        );

        assert_eq!(
            result,
            "TypeError: Illegal invocation|TypeError: Illegal invocation|\
             TypeError: Class constructor DomHandle cannot be invoked without 'new'|number"
        );
    }

    #[test]
    fn the_decoder_core_names_no_document_until_the_page_is_added() {
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = crate::bridge::test_runtime(dom);

        let result = rt
            .with_scope(|scope| {
                let core = create_core(scope);
                let read = |scope: &mut v8::PinScope<'_, '_>| {
                    let source = v8::String::new(
                        scope,
                        "(core) => { try { return String(core.documentNodeId()); } \
                         catch (e) { return e.constructor.name; } }",
                    )
                    .unwrap();
                    let function = v8::Script::compile(scope, source, None)
                        .and_then(|script| script.run(scope))
                        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
                        .unwrap();
                    let receiver = v8::undefined(scope).into();
                    function
                        .call(scope, receiver, &[core.into()])
                        .unwrap()
                        .to_rust_string_lossy(scope)
                };
                let before = read(scope);
                add_page_core(scope, core);
                let after = read(scope);
                Ok(format!("{before},{}", after.parse::<u32>().is_ok()))
            })
            .unwrap();

        assert_eq!(result, "TypeError,true");
    }

    #[test]
    fn a_parsed_document_is_released_when_its_handle_is_collected() {
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = crate::bridge::test_runtime(dom);
        assert_eq!(document_count(&mut rt), 1);

        call_with_core(
            &mut rt,
            r#"(core) => {
                globalThis.kept = new core.constructor("<i></i>", "https://example.com/");
                new core.constructor("<b></b>", "https://example.com/");
                return "";
            }"#,
        );
        rt.with_scope(|scope| {
            scope.low_memory_notification();
            Ok(())
        })
        .unwrap();
        assert_eq!(document_count(&mut rt), 2);

        rt.eval_to_string("kept = null").unwrap();
        rt.with_scope(|scope| {
            scope.low_memory_notification();
            Ok(())
        })
        .unwrap();
        assert_eq!(document_count(&mut rt), 1);
    }

    #[test]
    fn parsed_documents_are_released_with_the_isolate() {
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = crate::bridge::test_runtime(dom);
        call_with_core(
            &mut rt,
            r#"(core) => {
                globalThis.kept = new core.constructor("<i></i>", "https://example.com/");
                return "";
            }"#,
        );
        let registry = rt
            .with_scope(|scope| Ok(scope.get_slot::<DomRegistryHandle>().unwrap().clone()))
            .unwrap();
        assert_eq!(registry.len(), 2);

        drop(rt);

        // The parsed document went with its finalizer. Nothing removes the
        // page's entry; the registry itself is freed with its last `Rc`.
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn core_functions_live_on_its_prototype_so_the_dom_shim_can_shadow_them() {
        let dom = DomHandle::new("<p></p>", "https://example.com/");
        let mut rt = crate::bridge::test_runtime(dom);

        // The same steps as `installDetachedWrapperHooks` in the DOM shim.
        let result = call_with_core(
            &mut rt,
            r#"(core) => {
                const proto = Object.getPrototypeOf(core);
                const names = ["textEncodingName", "appendChildNode", "insertBeforeNode", "replaceChildNode", "removeNode"];
                const onPrototype = names.every((name) => typeof proto[name] === "function");
                const ownNames = Object.getOwnPropertyNames(core).length;
                const wrapper = function (...args) { return proto.removeNode.apply(this, args); };
                const shadowed = Reflect.set(core, "removeNode", wrapper) && core.removeNode === wrapper;
                return [onPrototype, ownNames, shadowed].join(",");
            }"#,
        );
        assert_eq!(result, "true,0,true");
    }

    #[test]
    fn bridge_reads_and_mutates_kitesurf_dom() {
        let dom = DomHandle::new(
            "<html><head><title>Snowkite</title></head><body><div id=\"app\">Hello</div></body></html>",
            "https://example.com/",
        );
        let mut rt = crate::bridge::test_runtime(dom);

        assert_eq!(
            call_with_core(&mut rt, "(core) => core.title()"),
            "Snowkite"
        );
        assert_eq!(
            call_with_core(&mut rt, "(core) => core.baseUrl()"),
            "https://example.com/"
        );

        let html = call_with_core(
            &mut rt,
            r#"(core) => {
                const app = core.getElementById("app");
                core.setAttribute(app, "data-ready", "true");
                const span = core.createElement("span");
                const txt = core.createTextNode(" World");
                core.appendChildNode(span, txt);
                core.appendChildNode(app, span);
                return core.outerHtml(app);
            }"#,
        );

        assert_eq!(
            html,
            r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
        );

        let app_id = rt.bindings().get_element_by_id("app");
        assert!(app_id >= 0);
        assert_eq!(
            rt.bindings().outer_html(app_id as u32),
            r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
        );
    }

    #[test]
    fn bridge_remove_and_text_methods() {
        let dom = DomHandle::new(
            r#"<div id="box" data-tmp="1"><p id="child">old</p></div>"#,
            "https://example.com/",
        );
        let mut rt = crate::bridge::test_runtime(dom);

        let inner = call_with_core(
            &mut rt,
            r#"(core) => {
                const box = core.getElementById("box");
                const child = core.getElementById("child");
                core.removeAttribute(box, "data-tmp");
                core.setNodeText(child, "updated");
                const beforeRemove = core.innerHtml(box);
                core.removeNode(child);
                return beforeRemove + "|" + core.outerHtml(box);
            }"#,
        );

        assert_eq!(inner, r#"<p id="child">updated</p>|<div id="box"></div>"#);
    }

    #[test]
    fn bridge_apply_ops_supports_set_inner_html() {
        let dom = DomHandle::new(
            r#"<html><body><div id="host">old</div></body></html>"#,
            "https://example.com/",
        );
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const host = document.getElementById("host");
                host.innerHTML = "<span class='tag'>new</span>";
                host.innerHTML;
                "#,
            )
            .unwrap();

        assert_eq!(out, r#"<span class="tag">new</span>"#);
    }
    #[test]
    fn text_decoder_retains_only_open_streams() {
        let dom = DomHandle::new("", "https://encoding.test/");
        let state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap();
        rt.eval_to_string(
            r#"
            const japanese = new TextDecoder("shift_jis");
            const utf8 = new TextDecoder();
            japanese.decode(Uint8Array.of(0x82), { stream: true });
            utf8.decode(Uint8Array.of(0xe2, 0x82), { stream: true });
            const oneShot = new TextDecoder();
            oneShot.decode(Uint8Array.of(0x61));
            let abandoned = new TextDecoder();
            abandoned.decode(Uint8Array.of(0xe2), { stream: true });
            "#,
        )
        .unwrap();

        rt.with_scope(|scope| {
            let state = scope.get_slot::<TextDecoderState>().unwrap();
            assert_eq!(state.streams.len(), 3);
            assert_eq!(state.owners.len(), 3);
            Ok(())
        })
        .unwrap();
        rt.eval_to_string("abandoned = null").unwrap();
        rt.with_scope(|scope| {
            scope.low_memory_notification();
            let state = scope.get_slot::<TextDecoderState>().unwrap();
            assert_eq!(state.streams.len(), 2);
            assert_eq!(state.owners.len(), 2);
            Ok(())
        })
        .unwrap();

        assert_eq!(
            rt.eval_to_string(
                "japanese.decode(Uint8Array.of(0xa0)) + utf8.decode(Uint8Array.of(0xac))"
            )
            .unwrap(),
            "あ€",
        );
        rt.with_scope(|scope| {
            let state = scope.get_slot::<TextDecoderState>().unwrap();
            assert!(state.streams.is_empty());
            assert!(state.owners.is_empty());
            Ok(())
        })
        .unwrap();
    }
}
