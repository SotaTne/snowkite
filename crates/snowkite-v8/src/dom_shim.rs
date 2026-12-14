//! `dom-shim` bootstrap specification and domain data types shared between
//! Rust and `js/dom-shim-bundle`.
//!
pub(crate) mod hooks;
mod initialize;
pub(crate) mod runtime;

use snowkite_state::StorageKind;

/// Initial page state passed to `initializePage(core, initialPageState)` (`InitialPageState` in
/// `js/dom-shim-bundle/src/globals.ts`).
#[derive(Debug, Clone, Default)]
pub struct InitialPageState {
    pub page_url: String,
    pub initial_cookie_string: String,
    pub initial_local_storage: Vec<(String, String)>,
    pub initial_session_storage: Vec<(String, String)>,
}

impl InitialPageState {
    pub fn for_url(page_url: impl Into<String>) -> Self {
        Self {
            page_url: page_url.into(),
            ..Self::default()
        }
    }

    pub(crate) fn string_entries<'a>(
        &'a self,
        character_set: &'a str,
    ) -> [(&'static str, &'a str); 3] {
        [
            ("pageUrl", &self.page_url),
            ("characterSet", character_set),
            ("initialCookieString", &self.initial_cookie_string),
        ]
    }

    pub(crate) fn pair_entries(&self) -> [(&'static str, &[(String, String)]); 2] {
        [
            ("initialLocalStorage", &self.initial_local_storage),
            ("initialSessionStorage", &self.initial_session_storage),
        ]
    }
}

/// A single mutation recorded from JS `localStorage` / `sessionStorage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsStorageOp {
    Set {
        kind: StorageKind,
        key: String,
        value: String,
    },
    Remove {
        kind: StorageKind,
        key: String,
    },
    Clear {
        kind: StorageKind,
    },
}

/// Typed document lifecycle event emitted from `dom-shim` (e.g. `document.close()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLifecycleEvent {
    DomContentLoaded,
    Load,
}

impl PageLifecycleEvent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DomContentLoaded => "DOMContentLoaded",
            Self::Load => "load",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::InitialPageState;
    use crate::host_callbacks::test_host;
    use crate::{DomHandle, JsRuntime};

    #[test]
    fn text_encoder_writes_complete_scalars_and_counts_utf16_units() {
        let state = InitialPageState::for_url("https://example.test/");
        let dom = DomHandle::new("<p>Ready</p>", &state.page_url);
        let mut runtime = JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap();
        assert_eq!(
            runtime
                .eval_to_string(
                    r#"
                const encoder = new TextEncoder();
                const bytes = new Uint8Array(7).fill(42);
                const partial = encoder.encodeInto("a😀", bytes.subarray(1, 5));
                const full = encoder.encodeInto("😀x", bytes.subarray(2, 6));
                const detached = new Uint8Array(3);
                detached.buffer.transfer();
                const empty = encoder.encodeInto("x", detached);
                [
                    partial.read, partial.written, full.read, full.written, bytes,
                    encoder.encode("\ud800A\udc00"), empty.read, empty.written,
                ].join("|")
            "#
                )
                .unwrap(),
            "1|1|2|4|42,97,240,159,152,128,42|239,191,189,65,239,191,189|0|0"
        );
    }

    #[test]
    fn text_encoder_checks_the_receiver_and_destination_brand() {
        let state = InitialPageState::for_url("https://example.test/");
        let dom = DomHandle::new("<p>Ready</p>", &state.page_url);
        let mut runtime = JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap();
        assert_eq!(
            runtime
                .eval_to_string(
                    r#"
                const encoder = new TextEncoder();
                const fake = new Int8Array(4);
                Object.defineProperty(fake, Symbol.toStringTag, { value: "Uint8Array" });
                [
                    () => encoder.encode.call({}),
                    () => encoder.encodeInto.call({}, "", new Uint8Array()),
                    () => encoder.encodeInto("", fake),
                    () => encoder.encode(Symbol()),
                ].every(fn => {
                    try { fn(); return false; } catch (error) { return error instanceof TypeError; }
                })
            "#
                )
                .unwrap(),
            "true"
        );
    }

    #[test]
    fn url_search_params_tolerate_malformed_escapes_and_utf8() {
        let state = InitialPageState::for_url("https://example.test/");
        let dom = DomHandle::new("<p>Ready</p>", &state.page_url);
        let mut runtime = JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap();

        assert_eq!(
            runtime
                .eval_to_string(
                    r#"
                    const params = new URLSearchParams('%ZZ=%ZZ+%E3%81%82&valid=%2B+%25');
                    const url = new URL('https://example.test/?q=%82%A0');
                    [
                        params.get('%ZZ'),
                        params.get('valid'),
                        new URLSearchParams('bom=%ZZ%EF%BB%BF').get('bom'),
                        url.search,
                        url.searchParams.get('q'),
                    ].join('|');
                    "#,
                )
                .unwrap(),
            "%ZZ あ|+ %|%ZZ\u{feff}|?q=%82%A0|��"
        );
    }

    #[test]
    fn dom_shim_snapshot_runs_real_browser_dom_apis() {
        let dom = DomHandle::new(
            r#"<!doctype html><html><head><title>Snowkite DOM</title></head><body><div id="app" class="root"><p class="item">One</p></div></body></html>"#,
            "https://snowkite.example/demo",
        );
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host())
            .expect("with_dom_shim should succeed");

        // Internal bootstrap hooks must not leak to page scripts.
        assert_eq!(
            rt.eval_to_string(
                "typeof globalThis.__ksCore + '|' + typeof globalThis.__snowkiteInitHooks"
            )
            .unwrap(),
            "undefined|undefined"
        );

        // Standard DOM reads, queries, mutations, events, and MutationObserver.
        let summary = rt
            .eval_to_string(
                r##"
                const app = document.querySelector("#app");
                let observed = 0;
                const mo = new MutationObserver((records) => {
                    observed += records.length;
                });
                mo.observe(app, { childList: true, attributes: true });

                const btn = document.createElement("button");
                btn.setAttribute("id", "go");
                btn.textContent = "Click me";
                let clicks = 0;
                btn.addEventListener("click", () => { clicks += 1; });
                app.appendChild(btn);
                btn.dispatchEvent(new Event("click"));

                const records = mo.takeRecords();
                observed += records.length;
                mo.disconnect();

                [
                    document.title,
                    document.querySelectorAll("#app > *").length,
                    document.getElementById("go").textContent,
                    clicks,
                    observed > 0,
                ].join("|");
                "##,
            )
            .unwrap();

        assert_eq!(summary, "Snowkite DOM|2|Click me|1|true");

        let go_id = rt.dom().get_element_by_id("go");
        assert!(go_id >= 0);
        assert_eq!(
            rt.dom().outer_html(go_id as u32),
            r#"<button id="go">Click me</button>"#
        );
    }

    #[test]
    fn dom_shim_window_globals_expose_self_location_navigator_and_base64() {
        let dom = DomHandle::new(
            "<html><body></body></html>",
            "https://app.example:8443/path/page.html?q=1#sec",
        );
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                let btoaErr = "";
                try { btoa("あ"); } catch (e) { btoaErr = e.name; }
                let atobErr = "";
                try { atob("!!!"); } catch (e) { atobErr = e.name; }
                console.log("smoke");
                [
                    self === globalThis,
                    top === globalThis,
                    parent === globalThis,
                    location.origin,
                    location.pathname,
                    location.search,
                    location.hash,
                    document.location === location,
                    navigator.webdriver,
                    navigator.userAgent.includes("Mozilla"),
                    btoa("Snowkite!"),
                    atob("U25vd2tpdGUh"),
                    btoaErr,
                    atobErr,
                ].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(
            out,
            "true|true|true|https://app.example:8443|/path/page.html|?q=1|#sec|true|true|true|U25vd2tpdGUh|Snowkite!|InvalidCharacterError|InvalidCharacterError"
        );
    }

    #[test]
    fn dom_shim_global_event_target_shares_window_listeners() {
        let dom = DomHandle::new("<html><body></body></html>", "https://events.example/");
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const log = [];
                const onPing = () => log.push("global-ping");
                globalThis.addEventListener("ping", onPing);
                window.addEventListener("ping", () => log.push("window-ping"));
                dispatchEvent(new Event("ping"));

                removeEventListener("ping", onPing);
                window.dispatchEvent(new Event("ping"));

                addEventListener("load", () => log.push("global-load"));
                document.open();
                document.write("<p>hello</p>");
                document.close();

                log.join("|");
                "#,
            )
            .unwrap();

        assert_eq!(out, "global-ping|window-ping|window-ping|global-load");
    }

    #[test]
    fn dom_shim_upstream_xml_serializer_works_end_to_end() {
        let dom = DomHandle::new(
            r#"<!DOCTYPE html><html><head><title>Ser</title></head><body><div id="x">a &amp; b</div></body></html>"#,
            "https://xml.example/",
        );
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const s = new XMLSerializer();
                const dtHtml5 = document.implementation.createDocumentType("html", "", "");
                const dtHtml4 = document.implementation.createDocumentType(
                    "html",
                    "-//W3C//DTD HTML 4.01//EN",
                    "http://www.w3.org/TR/html4/strict.dtd"
                );
                const textNode = document.createTextNode("1 < 2 & 3 > 0");
                const commentNode = document.createComment("hello");
                let invalidErr = "";
                try { s.serializeToString(null); } catch (e) { invalidErr = e.name; }

                [
                    s.serializeToString(dtHtml5),
                    s.serializeToString(dtHtml4),
                    s.serializeToString(document.getElementById("x")),
                    s.serializeToString(textNode),
                    s.serializeToString(commentNode),
                    invalidErr,
                ].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(
            out,
            r#"<!DOCTYPE html>|<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd">|<div xmlns="http://www.w3.org/1999/xhtml" id="x">a &amp; b</div>|1 &lt; 2 &amp; 3 &gt; 0|<!--hello-->|TypeError"#
        );
    }

    #[test]
    fn dom_shim_computed_style_reuses_stylo_values() {
        let dom = DomHandle::new(
            r#"<!DOCTYPE html><style>
                #target { color: red; width: 80px; padding: 2px; --accent: blue; }
                #target::before { content: "badge"; }
                #target::selection { color: blue; }
            </style><div id="target"></div>"#,
            "https://style.example/",
        );
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const target = document.getElementById("target");
                const style = getComputedStyle(target);
                const before = [
                    getComputedStyle === window.getComputedStyle,
                    style.color,
                    style.width,
                    style.getPropertyValue("--accent"),
                    style.getPropertyValue("padding"),
                    style.length > 0 && style[0] === style.item(0),
                    window.getComputedStyle(target, "::before").content,
                    getComputedStyle(target, "::after").color,
                    getComputedStyle(target, "::selection").color,
                ];
                let writeError;
                try { style.setProperty("color", "blue"); } catch (error) { writeError = error.name; }
                target.setAttribute("style", "color: green");
                [...before, writeError, style.color].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(
            out,
            r#"true|rgb(255, 0, 0)|80px|blue|2px|true|"badge"|rgb(255, 0, 0)|rgb(0, 0, 255)|NoModificationAllowedError|rgb(0, 128, 0)"#
        );
    }

    #[test]
    fn dom_shim_match_media_evaluates_queries_via_stylo() {
        let dom = DomHandle::new("<html><body></body></html>", "https://media.example/");
        let initial_page_state = InitialPageState::for_url(dom.base_url());
        let mut rt = JsRuntime::with_dom_shim(dom, &initial_page_state, test_host()).unwrap();

        let out = rt
            .eval_to_string(
                r#"
                const mql = window.matchMedia("(min-width: 100px)");
                const events = [];
                const onChange = () => events.push("modern");
                const onLegacy = () => events.push("legacy");
                mql.addEventListener("change", onChange);
                mql.addListener(onLegacy);
                mql.dispatchEvent({ type: "change" });
                mql.removeListener(onLegacy);
                mql.dispatchEvent({ type: "change" });

                [
                    matchMedia === window.matchMedia,
                    mql.media,
                    mql.matches,
                    matchMedia("screen").matches,
                    matchMedia("print").matches,
                    matchMedia("(min-width: 99999px)").matches,
                    matchMedia("(width >= 100px)").matches,
                    matchMedia("not print").matches,
                    matchMedia("print, (min-width: 100px)").matches,
                    matchMedia("not a valid (( query").matches,
                    events.join(","),
                ].join("|");
                "#,
            )
            .unwrap();

        assert_eq!(
            out,
            "true|(min-width: 100px)|true|true|false|false|true|true|true|false|modern,legacy,modern"
        );
    }

    #[test]
    fn template_contents_and_web_animations_reach_the_native_dom() {
        let state = InitialPageState::for_url("https://example.test/");
        let dom = DomHandle::new(
            r#"<body><template id="tp"></template><div id="box"></div></body>"#,
            &state.page_url,
        );
        let mut runtime = JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap();

        assert_eq!(
            runtime
                .eval_to_string(
                    r#"
                    const tp = document.getElementById('tp');
                    tp.innerHTML = '<i>x</i>';
                    [tp.content.firstChild.nodeName, tp.outerHTML].join('|')
                    "#,
                )
                .unwrap(),
            r#"I|<template id="tp"><i>x</i></template>"#
        );

        assert_eq!(
            runtime
                .eval_to_string(
                    r#"
                    const box = document.getElementById('box');
                    const animation = box.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 100 });
                    const timing = animation.effect.getComputedTiming();
                    animation.cancel();
                    let invalid;
                    try { box.animate([], { easing: 'bogus' }); invalid = 'no error'; }
                    catch (e) { invalid = e.constructor.name; }
                    [timing.activeDuration, timing.endTime, invalid].join('|')
                    "#,
                )
                .unwrap(),
            "100|100|TypeError"
        );
    }

    #[test]
    fn dom_parser_parses_a_document_apart_from_the_page() {
        let state = InitialPageState::for_url("https://example.test/");
        let dom = DomHandle::new(r#"<body><p id="page">page</p></body>"#, &state.page_url);
        let mut runtime = JsRuntime::with_dom_shim(dom, &state, test_host()).unwrap();

        assert_eq!(
            runtime
                .eval_to_string(
                    r#"
                    const parsed = new DOMParser().parseFromString(
                        '<p id="parsed">parsed</p><ul><li>a</li><li>b</li></ul>',
                        'text/html',
                    );
                    parsed.body.appendChild(parsed.createElement('hr'));
                    [
                        parsed.getElementById('parsed').textContent,
                        parsed.querySelectorAll('li').length,
                        parsed.body.lastChild.nodeName,
                        parsed.getElementById('page') === null,
                        document.getElementById('parsed') === null,
                        document.getElementById('page').textContent,
                    ].join('|')
                    "#,
                )
                .unwrap(),
            "parsed|2|HR|true|true|page"
        );
    }
}
