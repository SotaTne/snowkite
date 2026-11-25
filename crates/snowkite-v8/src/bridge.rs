use std::rc::Rc;

use kitesurf_core::DomHandle;

/// Install `globalThis.__ksCore` backed by the native `kitesurf_core::DomHandle`
/// stored in the isolate's type-safe slot.
pub fn install_core_bridge(scope: &mut v8::PinScope<'_, '_>) {
    let core_obj = v8::Object::new(scope);

    bind_fn(scope, core_obj, "title", cb_title);
    bind_fn(scope, core_obj, "baseUrl", cb_base_url);
    bind_fn(scope, core_obj, "getElementById", cb_get_element_by_id);
    bind_fn(scope, core_obj, "createElement", cb_create_element);
    bind_fn(scope, core_obj, "createTextNode", cb_create_text_node);
    bind_fn(scope, core_obj, "setAttribute", cb_set_attribute);
    bind_fn(scope, core_obj, "removeAttribute", cb_remove_attribute);
    bind_fn(scope, core_obj, "appendChildNode", cb_append_child_node);
    bind_fn(scope, core_obj, "removeNode", cb_remove_node);
    bind_fn(scope, core_obj, "setNodeText", cb_set_node_text);
    bind_fn(scope, core_obj, "outerHtml", cb_outer_html);
    bind_fn(scope, core_obj, "innerHtml", cb_inner_html);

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

fn set_string(scope: &mut v8::PinScope<'_, '_>, rv: &mut v8::ReturnValue<'_>, value: &str) {
    if let Some(val) = v8::String::new(scope, value) {
        rv.set(val.into());
    }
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

fn cb_get_element_by_id(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let id = arg_string(scope, &args, 0);
    rv.set_int32(dom.get_element_by_id(&id));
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

fn cb_create_text_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let text = arg_string(scope, &args, 0);
    rv.set_uint32(dom.create_text_node(&text));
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

fn cb_remove_node(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let dom = dom_from_scope(scope);
    let node_id = arg_u32(scope, &args, 0);
    rv.set_bool(dom.remove_node(node_id));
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
