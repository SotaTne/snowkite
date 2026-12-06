//! HTML classic `<script>` discovery via Kitesurf's [`DocScanner`] and execution ordering.

use serde::Deserialize;
use snowkite_v8::DocScanner;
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
struct ScanOutput {
    #[serde(rename = "baseHref")]
    base_href: Option<String>,
    #[serde(default)]
    scripts: Vec<ScannedScript>,
}

#[derive(Deserialize)]
struct ScannedScript {
    src: Option<String>,
    kind: String,
    defer: bool,
    #[serde(rename = "async")]
    is_async: bool,
    body: String,
}

/// Scan raw HTML with Kitesurf's [`DocScanner`] and return all classic JavaScript
/// `<script>` elements in document order, resolving relative `src` URLs against
/// `<base href>` (if present) or `page_url`.
pub(crate) fn scan_classic_scripts(html: &str, page_url: &Url) -> Vec<ClassicScript> {
    let mut scanner = DocScanner::new();
    scanner.push(html.as_bytes());
    let json = scanner.finish();
    let Ok(scan) = serde_json::from_str::<ScanOutput>(&json) else {
        return Vec::new();
    };

    let base_url = scan
        .base_href
        .as_deref()
        .map(str::trim)
        .filter(|href| !href.is_empty())
        .and_then(|href| page_url.join(href).ok())
        .unwrap_or_else(|| page_url.clone());

    let mut out = Vec::new();
    for script in scan.scripts {
        if script.kind != "classic" {
            continue;
        }
        if let Some(raw_src) = script.src {
            let trimmed = raw_src.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(url) = base_url.join(trimmed) else {
                continue;
            };
            out.push(ClassicScript {
                source: ScriptSource::External(url),
                defer: script.defer && !script.is_async,
            });
        } else if !script.body.trim().is_empty() {
            out.push(ClassicScript {
                source: ScriptSource::Inline(script.body),
                defer: false,
            });
        }
    }
    out
}

/// Order scripts for HTML classic execution: all non-deferred scripts in document
/// order, followed by all `defer` external scripts in document order.
pub(crate) fn order_for_execution(scripts: Vec<ClassicScript>) -> Vec<ClassicScript> {
    let (deferred, mut immediate): (Vec<_>, Vec<_>) = scripts.into_iter().partition(|s| s.defer);
    immediate.extend(deferred);
    immediate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_inline_external_defer_base_href_and_skips_template_or_module_scripts() {
        let html = concat!(
            "<!doctype html><html><head>",
            "<base href=\"https://cdn.example/assets/\">",
            "<script defer src=\"deferred.js\"></script>",
            "<script async defer src=\"async-wins.js\"></script>",
            "<script type=\"application/json\">{\"ignored\":true}</script>",
            "<script type=\"module\" src=\"mod.js\"></script>",
            "</head><body>",
            "<template><script>insideTemplateMustNotRun();</script></template>",
            "<script defer>inlineDeferIgnored();</script>",
            "<script type=\"text/javascript; charset=utf-8\" src=\"./ignored-param.js\"></script>",
            "<script type=\"text/javascript\" src=\"./main.js\"></script>",
            "<script src=\"/root.js\"></script>",
            "</body></html>",
        );
        let page_url = Url::parse("https://app.example/page/index.html").unwrap();

        let ordered = order_for_execution(scan_classic_scripts(html, &page_url));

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
}
