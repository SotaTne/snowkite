//! HTML classic `<script>` discovery, `<base href>` resolution, and execution ordering.

use serde::Deserialize;
use snowkite_v8::DomHandle;
use url::Url;

/// Where a classic `<script>` gets its JavaScript source text from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScriptSource {
    Inline(String),
    External(Url),
}

/// A classic JavaScript `<script>` discovered in document tree order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassicScript {
    pub source: ScriptSource,
    /// `true` for external `<script src="..." defer>` (without `async`).
    /// Per HTML spec, `defer` is ignored on inline scripts and when `async` is also present.
    pub defer: bool,
}

#[derive(Deserialize)]
struct AttributeListPayload {
    #[serde(default)]
    attributes: Option<Vec<String>>,
}

/// Collect all classic JavaScript `<script>` elements in document tree order,
/// resolving relative `src` URLs against the first `<base href>` (if any) or `page_url`.
pub(crate) fn collect_classic_scripts(dom: &DomHandle, page_url: &Url) -> Vec<ClassicScript> {
    let base_url = resolve_base_url(dom, page_url);
    let script_ids = dom.query_selector_all_native("script").unwrap_or_default();

    let mut scripts = Vec::new();
    for id in script_ids {
        let Ok(uid) = u32::try_from(id) else {
            continue;
        };
        let attrs = read_attributes(dom, uid);
        if !is_classic_js_type(attr_value(&attrs, "type")) {
            continue;
        }

        if let Some(raw_src) = attr_value(&attrs, "src") {
            let trimmed = raw_src.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(url) = base_url.join(trimmed) else {
                continue;
            };
            let defer = has_attr(&attrs, "defer") && !has_attr(&attrs, "async");
            scripts.push(ClassicScript {
                source: ScriptSource::External(url),
                defer,
            });
        } else {
            let body = dom.text_content(uid);
            if body.trim().is_empty() {
                continue;
            }
            scripts.push(ClassicScript {
                source: ScriptSource::Inline(body),
                defer: false,
            });
        }
    }
    scripts
}

/// Order scripts for HTML classic execution: all non-deferred scripts in document
/// order, followed by all `defer` external scripts in document order.
pub(crate) fn order_for_execution(scripts: Vec<ClassicScript>) -> Vec<ClassicScript> {
    let (deferred, mut immediate): (Vec<_>, Vec<_>) = scripts.into_iter().partition(|s| s.defer);
    immediate.extend(deferred);
    immediate
}

fn resolve_base_url(dom: &DomHandle, page_url: &Url) -> Url {
    let Ok(id) = dom.query_selector_native("base[href]") else {
        return page_url.clone();
    };
    let Ok(uid) = u32::try_from(id) else {
        return page_url.clone();
    };
    let attrs = read_attributes(dom, uid);
    attr_value(&attrs, "href")
        .map(str::trim)
        .filter(|href| !href.is_empty())
        .and_then(|href| page_url.join(href).ok())
        .unwrap_or_else(|| page_url.clone())
}

fn read_attributes(dom: &DomHandle, node_id: u32) -> Vec<(String, String)> {
    let Ok(Some(json)) = dom.attribute_list_json(node_id) else {
        return Vec::new();
    };
    let Ok(payload) = serde_json::from_str::<AttributeListPayload>(&json) else {
        return Vec::new();
    };
    payload
        .attributes
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[k, v]| (k.clone(), v.clone()))
        .collect()
}

fn attr_value<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn has_attr(attrs: &[(String, String)], name: &str) -> bool {
    attr_value(attrs, name).is_some()
}

/// WHATWG HTML JavaScript MIME type essence match for classic `<script>` elements.
fn is_classic_js_type(raw_type: Option<&str>) -> bool {
    let Some(raw) = raw_type else {
        return true;
    };
    let essence = raw.split(';').next().unwrap_or("").trim();
    if essence.is_empty() {
        return true;
    }
    matches!(
        essence.to_ascii_lowercase().as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_inline_external_defer_and_resolves_base_href() {
        let html = concat!(
            "<!doctype html><html><head>",
            "<base href=\"https://cdn.example/assets/\">",
            "<script defer src=\"deferred.js\"></script>",
            "<script async defer src=\"async-wins.js\"></script>",
            "<script type=\"application/json\">{\"ignored\":true}</script>",
            "<script type=\"module\" src=\"mod.js\"></script>",
            "</head><body>",
            "<script defer>inlineDeferIgnored();</script>",
            "<script type=\"text/javascript; charset=utf-8\" src=\"./main.js\"></script>",
            "<script src=\"/root.js\"></script>",
            "</body></html>",
        );
        let page_url = Url::parse("https://app.example/page/index.html").unwrap();
        let dom = DomHandle::new(html, page_url.as_str());

        let collected = collect_classic_scripts(&dom, &page_url);
        let ordered = order_for_execution(collected);

        assert_eq!(
            ordered,
            vec![
                ClassicScript {
                    source: ScriptSource::External(
                        Url::parse("https://cdn.example/assets/async-wins.js").unwrap()
                    ),
                    defer: false,
                },
                ClassicScript {
                    source: ScriptSource::Inline("inlineDeferIgnored();".to_string()),
                    defer: false,
                },
                ClassicScript {
                    source: ScriptSource::External(
                        Url::parse("https://cdn.example/assets/main.js").unwrap()
                    ),
                    defer: false,
                },
                ClassicScript {
                    source: ScriptSource::External(
                        Url::parse("https://cdn.example/root.js").unwrap()
                    ),
                    defer: false,
                },
                ClassicScript {
                    source: ScriptSource::External(
                        Url::parse("https://cdn.example/assets/deferred.js").unwrap()
                    ),
                    defer: true,
                },
            ]
        );
    }

    #[test]
    fn classic_js_type_matches_html_spec_mime_types() {
        assert!(is_classic_js_type(None));
        assert!(is_classic_js_type(Some("")));
        assert!(is_classic_js_type(Some("  ")));
        assert!(is_classic_js_type(Some("text/javascript")));
        assert!(is_classic_js_type(Some(
            "APPLICATION/JAVASCRIPT; charset=utf-8"
        )));
        assert!(!is_classic_js_type(Some("module")));
        assert!(!is_classic_js_type(Some("importmap")));
        assert!(!is_classic_js_type(Some("application/json")));
    }
}
