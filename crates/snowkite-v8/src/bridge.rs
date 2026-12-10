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

/// Build a V8 object exposing native `kitesurf_core::DomHandle` methods backed
/// by the isolate's type-safe `Rc<DomHandle>` slot.
///
/// For `dom-shim` runtimes, this object is passed as `core` to `initializePage(core, initialPageState)`
/// and is never attached to `globalThis`.
pub fn create_core_object<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let core_obj = create_text_decoder_core(scope);
    bind_page_core(scope, core_obj);
    core_obj
}

/// Create the part of the private core that can be used before a DOM exists.
pub(crate) fn create_text_decoder_core<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    if scope.get_slot::<TextDecoderState>().is_none() {
        scope.set_slot(TextDecoderState::default());
    }
    let core_obj = v8::Object::new(scope);
    bind_fn(scope, core_obj, "textEncodingName", cb_text_encoding_name);
    bind_fn(scope, core_obj, "decodeText", cb_decode_text);
    core_obj
}

/// Add callbacks whose state becomes available when a page is bound.
pub(crate) fn bind_page_core<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    core_obj: v8::Local<'s, v8::Object>,
) {
    // Tree metadata & reads
    bind_fn(scope, core_obj, "documentNodeId", cb_document_node_id);
    bind_fn(scope, core_obj, "baseEpoch", cb_base_epoch);
    bind_fn(scope, core_obj, "title", cb_title);
    bind_fn(scope, core_obj, "baseUrl", cb_base_url);
    bind_fn(scope, core_obj, "nodeInfo", cb_node_info);
    bind_fn(scope, core_obj, "nodeIdentity", cb_node_identity);
    bind_fn(scope, core_obj, "attributeList", cb_attribute_list);
    bind_fn(scope, core_obj, "idAttribute", cb_id_attribute);
    bind_fn(scope, core_obj, "parentId", cb_parent_id);
    bind_fn(scope, core_obj, "childIds", cb_child_ids);
    bind_fn(scope, core_obj, "childCount", cb_child_count);
    bind_fn(scope, core_obj, "childIdAt", cb_child_id_at);
    bind_fn(scope, core_obj, "descendantsOf", cb_descendants_of);
    bind_fn(
        scope,
        core_obj,
        "isInclusiveAncestor",
        cb_is_inclusive_ancestor,
    );

    // Selectors & queries
    bind_fn(scope, core_obj, "getElementById", cb_get_element_by_id);
    bind_fn(scope, core_obj, "querySelector", cb_query_selector);
    bind_fn(scope, core_obj, "querySelectorAll", cb_query_selector_all);
    bind_fn(
        scope,
        core_obj,
        "querySelectorAllInSubtree",
        cb_query_selector_all_in_subtree,
    );
    bind_fn(scope, core_obj, "matchesInSubtree", cb_matches_in_subtree);
    bind_fn(scope, core_obj, "closestInTree", cb_closest_in_tree);

    // Mutations & serialization
    bind_fn(scope, core_obj, "createElement", cb_create_element);
    bind_fn(scope, core_obj, "createElementNS", cb_create_element_ns);
    bind_fn(scope, core_obj, "createTextNode", cb_create_text_node);
    bind_fn(scope, core_obj, "createComment", cb_create_comment);
    bind_fn(scope, core_obj, "setCommentData", cb_set_comment_data);
    bind_fn(scope, core_obj, "deepCloneNode", cb_deep_clone_node);
    bind_fn(scope, core_obj, "appendChildNode", cb_append_child_node);
    bind_fn(scope, core_obj, "insertBeforeNode", cb_insert_before_node);
    bind_fn(scope, core_obj, "replaceChildNode", cb_replace_child_node);
    bind_fn(scope, core_obj, "removeNode", cb_remove_node);
    bind_fn(scope, core_obj, "dropNode", cb_drop_node);
    bind_fn(scope, core_obj, "setAttribute", cb_set_attribute);
    bind_fn(scope, core_obj, "removeAttribute", cb_remove_attribute);
    bind_fn(scope, core_obj, "setNodeText", cb_set_node_text);
    bind_fn(scope, core_obj, "textContent", cb_text_content);
    bind_fn(scope, core_obj, "outerHTML", cb_outer_html);
    bind_fn(scope, core_obj, "outerHtml", cb_outer_html);
    bind_fn(scope, core_obj, "innerHTML", cb_inner_html);
    bind_fn(scope, core_obj, "innerHtml", cb_inner_html);
    bind_fn(scope, core_obj, "serializeXml", cb_serialize_xml);
    bind_fn(scope, core_obj, "applyOps", cb_apply_ops);

    // Shadow DOM & detached roots
    bind_fn(scope, core_obj, "attachShadow", cb_attach_shadow);
    bind_fn(scope, core_obj, "shadowRootId", cb_shadow_root_id);
    bind_fn(scope, core_obj, "shadowHostId", cb_shadow_host_id);
    bind_fn(
        scope,
        core_obj,
        "containingShadowRootId",
        cb_containing_shadow_root_id,
    );
    bind_fn(scope, core_obj, "assignedSlotOf", cb_assigned_slot_of);
    bind_fn(scope, core_obj, "assignedNodesOf", cb_assigned_nodes_of);
    bind_fn(scope, core_obj, "detachedRoots", cb_detached_roots);

    // Style & layout
    bind_fn(scope, core_obj, "layoutMode", cb_layout_mode);
    bind_fn(scope, core_obj, "viewportSize", cb_viewport_size);
    bind_fn(scope, core_obj, "matchMedia", cb_match_media);
    bind_fn(scope, core_obj, "computedStyle", cb_computed_style);
    bind_fn(
        scope,
        core_obj,
        "computedStyleValue",
        cb_computed_style_value,
    );
    bind_fn(
        scope,
        core_obj,
        "getInlinePropertyValue",
        cb_get_inline_property_value,
    );

    bind_fn(
        scope,
        core_obj,
        "percentEncodeAfterEncoding",
        cb_percent_encode_after_encoding,
    );

    // Resource, timer, & fetch hooks
    bind_fn(
        scope,
        core_obj,
        "pumpResourceMessages",
        cb_pump_resource_messages,
    );
    bind_fn(scope, core_obj, "scheduleTimer", cb_schedule_timer);
    bind_fn(scope, core_obj, "clearTimer", cb_clear_timer);
    bind_fn(scope, core_obj, "enqueueFetch", cb_enqueue_fetch);
    bind_fn(scope, core_obj, "consoleCall", cb_console_call);
}

/// Install `globalThis.__ksCore` backed by the native `kitesurf_core::DomHandle`
/// stored in the isolate's type-safe slot.
pub fn install_core_bridge(scope: &mut v8::PinScope<'_, '_>) {
    let core_obj = create_core_object(scope);
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, "__ksCore").unwrap();
    global.set(scope, key.into(), core_obj.into());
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

fn dom_from_scope(scope: &v8::PinScope<'_, '_>) -> Rc<DomHandle> {
    Rc::clone(
        scope
            .get_slot::<Rc<DomHandle>>()
            .expect("missing DomHandle isolate slot"),
    )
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
    let id = host.borrow_mut().enqueue_fetch(url, method, headers, body);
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
    args.get(idx)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default()
}

fn arg_u32(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    idx: i32,
) -> u32 {
    args.get(idx).uint32_value(scope).unwrap_or(0)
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
    let arr = v8::Array::new(scope, values.len() as i32);
    for (i, &v) in values.iter().enumerate() {
        let num = v8::Integer::new_from_unsigned(scope, v);
        arr.set_index(scope, i as u32, num.into());
    }
    rv.set(arr.into());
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

fn cb_document_node_id(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    rv.set_uint32(dom.document_node_id());
}

fn cb_base_epoch(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    rv.set_double(dom.base_epoch());
}

fn cb_title(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    set_string(scope, &mut rv, &dom.title());
}

fn cb_base_url(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    set_string(scope, &mut rv, &dom.base_url());
}

fn cb_node_info(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    set_json_result(scope, &mut rv, dom.node_info_json(node_id));
}

fn cb_node_identity(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    set_json_result(scope, &mut rv, dom.node_identity_json(node_id));
}

fn cb_attribute_list(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    set_json_result(scope, &mut rv, dom.attribute_list_json(node_id));
}

fn cb_id_attribute(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    match dom.id_attribute(node_id) {
        Some(id) => set_string(scope, &mut rv, &id),
        None => rv.set_undefined(),
    }
}

fn cb_parent_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.parent_id(node_id));
}

fn cb_child_count(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_uint32(dom.child_count(node_id));
}

fn cb_child_id_at(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let index = arg_u32(scope, &args, 1);
    rv.set_int32(dom.child_id_at(node_id, index));
}

fn cb_child_ids(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let ids = dom.child_ids(node_id);
    set_u32_array(scope, &mut rv, &ids);
}

fn cb_descendants_of(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let ids = dom.descendants_of(node_id);
    set_u32_array(scope, &mut rv, &ids);
}

fn cb_is_inclusive_ancestor(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let ancestor = arg_u32(scope, &args, 0);
    let node = arg_u32(scope, &args, 1);
    rv.set_bool(dom.is_inclusive_ancestor(ancestor, node));
}

fn cb_get_element_by_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let id = arg_string(scope, &args, 0);
    rv.set_int32(dom.get_element_by_id(&id));
}

fn cb_query_selector(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let sel = arg_string(scope, &args, 1);
    match dom.closest_in_tree_native(node_id, &sel) {
        Ok(id) => rv.set_int32(id),
        Err(msg) => throw_error(scope, &msg),
    }
}

fn cb_create_element(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let tag = arg_string(scope, &args, 0);
    rv.set_uint32(dom.create_element(&tag));
}

fn cb_create_element_ns(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let ns = arg_string(scope, &args, 0);
    let qname = arg_string(scope, &args, 1);
    rv.set_uint32(dom.create_element_ns(&ns, &qname));
}

fn cb_create_text_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let text = arg_string(scope, &args, 0);
    rv.set_uint32(dom.create_text_node(&text));
}

fn cb_create_comment(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let text = arg_string(scope, &args, 0);
    rv.set_uint32(dom.create_comment(&text));
}

fn cb_set_comment_data(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let text = arg_string(scope, &args, 1);
    rv.set_bool(dom.set_comment_data(node_id, &text));
}

fn cb_deep_clone_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_uint32(dom.deep_clone_node(node_id));
}

fn cb_append_child_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let parent = arg_u32(scope, &args, 0);
    let child = arg_u32(scope, &args, 1);
    rv.set_bool(dom.append_child_node(parent, child));
}

fn cb_insert_before_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
    let new_child = arg_u32(scope, &args, 0);
    let old_child = arg_u32(scope, &args, 1);
    rv.set_bool(dom.replace_child_node(new_child, old_child));
}

fn cb_remove_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_bool(dom.remove_node(node_id));
}

fn cb_drop_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_bool(dom.drop_node(node_id));
}

fn cb_set_attribute(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let name = arg_string(scope, &args, 1);
    let value = arg_string(scope, &args, 2);
    rv.set_bool(dom.set_attribute(node_id, &name, &value));
}

fn cb_remove_attribute(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let name = arg_string(scope, &args, 1);
    rv.set_bool(dom.remove_attribute(node_id, &name));
}

fn cb_set_node_text(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let text = arg_string(scope, &args, 1);
    rv.set_bool(dom.set_node_text(node_id, &text));
}

fn cb_text_content(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    set_string(scope, &mut rv, &dom.text_content(node_id));
}

fn cb_outer_html(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let html = dom.outer_html(node_id);
    set_string(scope, &mut rv, &html);
}

fn cb_inner_html(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let html = dom.inner_html(node_id);
    set_string(scope, &mut rv, &html);
}

fn cb_serialize_xml(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
    let host_id = arg_u32(scope, &args, 0);
    let mode = arg_string(scope, &args, 1);
    rv.set_int32(dom.attach_shadow(host_id, &mode));
}

fn cb_shadow_root_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let host_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.shadow_root_id(host_id));
}

fn cb_shadow_host_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.shadow_host_id(node_id));
}

fn cb_containing_shadow_root_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.containing_shadow_root_id(node_id));
}

fn cb_assigned_slot_of(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_int32(dom.assigned_slot_of(node_id));
}

fn cb_assigned_nodes_of(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let slot_id = arg_u32(scope, &args, 0);
    let ids = dom.assigned_nodes_of(slot_id);
    set_u32_array(scope, &mut rv, &ids);
}

fn cb_detached_roots(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let ids = arg_u32_vec(scope, &args, 0);
    let roots = dom.detached_roots(ids);
    set_i32_array(scope, &mut rv, &roots);
}

fn cb_layout_mode(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    set_string(scope, &mut rv, &dom.layout_mode_str());
}

fn cb_viewport_size(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let size = dom.viewport_size();
    set_u32_array(scope, &mut rv, &size);
}

fn cb_match_media(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let query = arg_string(scope, &args, 0);
    rv.set_bool(dom.match_media(&query));
}

fn cb_computed_style(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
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
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    let property = arg_string(scope, &args, 1);
    match dom.computed_style_value(node_id, &property) {
        Some(value) => set_string(scope, &mut rv, &value),
        None => rv.set_null(),
    }
}

fn cb_get_inline_property_value(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let css = arg_string(scope, &args, 0);
    let property = arg_string(scope, &args, 1);
    set_string(
        scope,
        &mut rv,
        &kitesurf_core::get_inline_property_value(&css, &property),
    );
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

    let state = scope.get_slot_mut::<TextDecoderState>().unwrap();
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
        let state = scope.get_slot_mut::<TextDecoderState>().unwrap();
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

fn cb_pump_resource_messages(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    dom.pump_resource_messages();
}

fn cb_apply_ops(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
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
mod tests {
    use super::{create_core_object, TextDecoderState};
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, InitialPageState, JsRuntime};

    /// Call `function_source` with a fresh private core, as `initializePage` receives it.
    fn call_with_core(rt: &mut JsRuntime, function_source: &str) -> String {
        rt.with_scope(|scope| {
            let core = create_core_object(scope);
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

    #[test]
    fn bridge_reads_and_mutates_kitesurf_dom() {
        let dom = DomHandle::new(
            "<html><head><title>Snowkite</title></head><body><div id=\"app\">Hello</div></body></html>",
            "https://example.com/",
        );
        let mut rt = JsRuntime::new(dom, test_host());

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

        let app_id = rt.dom().get_element_by_id("app");
        assert!(app_id >= 0);
        assert_eq!(
            rt.dom().outer_html(app_id as u32),
            r#"<div id="app" data-ready="true">Hello<span> World</span></div>"#
        );
    }

    #[test]
    fn bridge_remove_and_text_methods() {
        let dom = DomHandle::new(
            r#"<div id="box" data-tmp="1"><p id="child">old</p></div>"#,
            "https://example.com/",
        );
        let mut rt = JsRuntime::new(dom, test_host());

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
