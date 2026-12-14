//! Native documents and the JavaScript `DomHandle` objects that name them.
//!
//! An isolate can hold several documents: the page's own, and one for each
//! `DOMParser` result. Each `DomHandle` object keeps the id of its document in
//! an internal field, and a core function looks its document up from `this`,
//! as a wasm-bindgen method reads its instance pointer.
//!
//! The isolate slot holds one [`DomRegistryHandle`], which shares the
//! [`DomRegistry`], the table from ids to documents. The internal field is
//! read and written only through [`DomHandleObject`]. The page's document is owned by `PageBindings`. A document made by
//! `new DomHandle(html, baseUrl)` is owned by a [`DocumentOwner`], which the
//! handle's guaranteed finalizer drops once the handle is collected or the
//! isolate is torn down.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{self, Rc};

use kitesurf_core::DomHandle;

use super::{string_from_value, throw_type_error};

/// The internal field of a `DomHandle` object that holds its document id.
const DOCUMENT_ID_FIELD: usize = 0;

/// The documents of one isolate, by id. The page document is always
/// registered.
pub(crate) struct DomRegistry {
    next_id: u32,
    page_id: u32,
    entries: HashMap<u32, DomEntry>,
}

struct DomEntry {
    /// The owner keeps the document alive, so this never holds it.
    dom: rc::Weak<DomHandle>,
    /// Keeps the handle's finalizer installed. Dropping a `v8::Weak` removes
    /// its finalizer. `None` for the page, whose document `PageBindings` owns.
    handle: Option<v8::Weak<v8::Object>>,
}

impl DomRegistry {
    fn insert(&mut self, dom: &Rc<DomHandle>) -> u32 {
        // Ids are never reused, so a stale id cannot name another document.
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).expect("document ids exhausted");
        self.entries.insert(
            id,
            DomEntry {
                dom: Rc::downgrade(dom),
                handle: None,
            },
        );
        id
    }

    fn get(&self, id: u32) -> Option<Rc<DomHandle>> {
        self.entries.get(&id)?.dom.upgrade()
    }
}

/// The shared [`DomRegistry`] of an isolate, as its slot holds it.
#[derive(Clone)]
pub(crate) struct DomRegistryHandle(Rc<RefCell<DomRegistry>>);

impl DomRegistryHandle {
    /// Create a registry holding the page document.
    pub(crate) fn new(page: &Rc<DomHandle>) -> Self {
        let page_id = 0;
        let page_entry = DomEntry {
            dom: Rc::downgrade(page),
            handle: None,
        };
        Self(Rc::new(RefCell::new(DomRegistry {
            next_id: page_id + 1,
            page_id,
            entries: HashMap::from([(page_id, page_entry)]),
        })))
    }

    /// The registry in the isolate's slot, once the runtime is bound.
    fn from_slot(isolate: &v8::Isolate) -> Option<Self> {
        isolate.get_slot::<Self>().cloned()
    }

    /// The document `handle` names, if it names a live one.
    fn document(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandleObject<'_>,
    ) -> Option<Rc<DomHandle>> {
        let id = handle.id(scope)?;
        self.0.borrow().get(id)
    }

    /// Make `handle` name the page document.
    fn attach_page(&self, scope: &mut v8::PinScope<'_, '_>, handle: DomHandleObject<'_>) {
        let page_id = self.0.borrow().page_id;
        handle.set_id(scope, page_id);
    }

    /// Register `dom` and make `handle` name it. A [`DocumentOwner`] given to
    /// the handle's guaranteed finalizer keeps `dom` alive until the handle is
    /// collected or the isolate is torn down.
    fn adopt(&self, scope: &mut v8::PinScope<'_, '_>, handle: DomHandleObject<'_>, dom: DomHandle) {
        let dom = Rc::new(dom);
        let id = self.0.borrow_mut().insert(&dom);
        handle.set_id(scope, id);

        let owner = DocumentOwner {
            id,
            _dom: dom,
            registry: self.clone(),
        };
        let weak =
            v8::Weak::with_guaranteed_finalizer(scope, handle.0, Box::new(move || drop(owner)));
        let mut registry = self.0.borrow_mut();
        let entry = registry
            .entries
            .get_mut(&id)
            .expect("the entry was just inserted");
        entry.handle = Some(weak);
    }

    /// The number of registered documents, the page's included.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.borrow().entries.len()
    }
}

/// Owns a document made by `new DomHandle(...)` for as long as its handle
/// lives.
struct DocumentOwner {
    id: u32,
    _dom: Rc<DomHandle>,
    registry: DomRegistryHandle,
}

impl Drop for DocumentOwner {
    fn drop(&mut self) {
        // Release the borrow before the entry drops: dropping its `v8::Weak`
        // reaches into the isolate.
        let entry = self.registry.0.borrow_mut().entries.remove(&self.id);
        drop(entry);
    }
}

/// A JavaScript object that may be a `DomHandle`, which keeps its document id
/// in an internal field.
#[derive(Clone, Copy)]
struct DomHandleObject<'s>(v8::Local<'s, v8::Object>);

impl DomHandleObject<'_> {
    /// The document id, or `None` if the object has no id, as a plain object
    /// or a handle not yet attached.
    fn id(self, scope: &mut v8::PinScope<'_, '_>) -> Option<u32> {
        let field = self.0.get_internal_field(scope, DOCUMENT_ID_FIELD)?;
        let value = v8::Local::<v8::Value>::try_from(field).ok()?;
        if !value.is_uint32() {
            return None;
        }
        value.uint32_value(scope)
    }

    fn set_id(self, scope: &mut v8::PinScope<'_, '_>, id: u32) {
        let id = v8::Integer::new_from_unsigned(scope, id);
        assert!(self.0.set_internal_field(DOCUMENT_ID_FIELD, id.into()));
    }
}

/// Create the `DomHandle` class and one handle that names no document yet.
///
/// The class's prototype is empty; the caller adds the document functions.
/// The handle is made without running the constructor, which always parses
/// a new document.
pub(super) fn create_class<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> (v8::Local<'s, v8::Function>, v8::Local<'s, v8::Object>) {
    let template = v8::FunctionTemplate::new(scope, construct);
    let name = v8::String::new(scope, "DomHandle").unwrap();
    template.set_class_name(name);
    let instance = template.instance_template(scope);
    instance.set_internal_field_count(DOCUMENT_ID_FIELD + 1);
    let class = template
        .get_function(scope)
        .expect("failed to build the DomHandle class");
    let handle = instance
        .new_instance(scope)
        .expect("failed to build a DomHandle object");
    (class, handle)
}

/// `new DomHandle(html, baseUrl)`: parse `html` into a new document, as the
/// wasm-bindgen constructor does.
fn construct(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_>,
) {
    if args.new_target().is_undefined() {
        throw_type_error(
            scope,
            "Class constructor DomHandle cannot be invoked without 'new'",
        );
        return;
    }
    let html = string_from_value(scope, args.get(0));
    let base_url = string_from_value(scope, args.get(1));
    let Some(registry) = DomRegistryHandle::from_slot(scope) else {
        throw_type_error(scope, "DomHandle is not available before the page is bound");
        return;
    };
    registry.adopt(
        scope,
        DomHandleObject(args.this()),
        DomHandle::new(&html, &base_url),
    );
}

/// Make `core` name the page document.
pub(super) fn attach_page(scope: &mut v8::PinScope<'_, '_>, core: v8::Local<'_, v8::Object>) {
    DomRegistryHandle::from_slot(scope)
        .expect("the registry must be in its slot before the page core is built")
        .attach_page(scope, DomHandleObject(core));
}

/// The document `this` names. Otherwise throw a `TypeError`, as a WebIDL
/// method does for a receiver of the wrong type, and return `None`.
pub(super) fn document_of(
    scope: &mut v8::PinScope<'_, '_>,
    this: v8::Local<'_, v8::Object>,
) -> Option<Rc<DomHandle>> {
    let dom = DomRegistryHandle::from_slot(scope)
        .and_then(|registry| registry.document(scope, DomHandleObject(this)));
    if dom.is_none() {
        throw_type_error(scope, "Illegal invocation");
    }
    dom
}
