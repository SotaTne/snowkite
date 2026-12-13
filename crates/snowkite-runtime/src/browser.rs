//! High-level [`Browser`] driving HTTP navigation, cookie state, and [`Page`] creation
//! over pluggable [`StateProvider`] and [`HttpTransport`] implementations.

use snowkite_io::{HttpRequest, HttpResponse, HttpTransport};
use snowkite_state::{CookieStore, StateProvider};
use url::{Origin, Url};

use crate::cookies::{apply_set_cookie_header, cookie_header_for_url};
use crate::error::{RuntimeError, RuntimeResult};
use crate::page::Page;
use crate::scripts::{order_for_execution, scan_classic_scripts, ScriptSource};

/// Matches WHATWG Fetch and Kitesurf's `MAX_REDIRECT_HOPS`.
pub const MAX_REDIRECT_HOPS: usize = 20;

/// Final outcome of [`walk_redirects`].
pub(crate) struct WalkResult {
    pub final_url: Url,
    pub response: HttpResponse,
    #[allow(dead_code)]
    pub hops: usize,
}

/// Stateless-core browser session parameterized by any [`StateProvider`] and [`HttpTransport`].
pub struct Browser<S: StateProvider, T: HttpTransport> {
    state: S,
    transport: T,
}

impl<S: StateProvider, T: HttpTransport> Browser<S, T> {
    /// Create a new browser using `state` for persistence and `transport` for HTTP I/O.
    pub fn new(state: S, transport: T) -> Self {
        Self { state, transport }
    }

    pub fn state(&self) -> &S {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut S {
        &mut self.state
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub(crate) fn split_mut(&mut self) -> (&mut S, &T) {
        (&mut self.state, &self.transport)
    }

    /// Navigate to `url`, following redirects while syncing cookies via `self.state`,
    /// then boot a live [`Page`] and execute classic `<script>` elements in HTML order.
    pub async fn goto(&mut self, url: &str) -> RuntimeResult<Page> {
        self.goto_with_init_script(url, None).await
    }

    /// Like [`Self::goto`], but optionally evaluates `init_script` after `dom-shim`
    /// bootstrap and before any `<script>` elements in the document execute.
    pub async fn goto_with_init_script(
        &mut self,
        url: &str,
        init_script: Option<&str>,
    ) -> RuntimeResult<Page> {
        let target = Url::parse(url)?;
        let walk = walk_redirects(target, self.state.cookies_mut(), &self.transport).await?;
        let content_type = content_type(&walk.response).to_owned();
        let (page, html) = Page::init_with_html_bytes(
            walk.final_url,
            walk.response.body,
            &content_type,
            &self.state,
        )?;
        self.run_scripts(page, &html, init_script).await
    }

    /// Boot a live [`Page`] from raw `html` associated with `base_url` and execute
    /// classic `<script>` elements in HTML order.
    pub async fn load_html(&mut self, base_url: &str, html: &str) -> RuntimeResult<Page> {
        let target = Url::parse(base_url)?;
        let page = Page::init_with_state(target, html, &self.state)?;
        self.run_scripts(page, html, None).await
    }

    async fn run_scripts(
        &mut self,
        mut page: Page,
        html: &str,
        init_script: Option<&str>,
    ) -> RuntimeResult<Page> {
        if let Some(script) = init_script {
            page.eval_to_string(script)?;
        }

        let scripts = order_for_execution(scan_classic_scripts(html, page.url()));
        for script in scripts {
            match script.source {
                ScriptSource::Inline(code) => {
                    page.eval_to_string(&code)?;
                }
                ScriptSource::External(script_url) => {
                    let fetched =
                        walk_redirects(script_url, self.state.cookies_mut(), &self.transport)
                            .await?;
                    if fetched.response.is_success() {
                        let body = String::from_utf8_lossy(&fetched.response.body);
                        if !body.trim().is_empty() {
                            page.refresh_cookie_string(&self.state)?;
                            page.eval_to_string(&body)?;
                        }
                    }
                }
            }
        }

        self.load_static_iframes(&mut page).await?;
        page.sync_state(&mut self.state)?;
        Ok(page)
    }

    async fn load_static_iframes(&mut self, page: &mut Page) -> RuntimeResult<()> {
        let sources = page.static_iframe_urls()?;
        if sources.iter().all(String::is_empty) {
            return Ok(());
        }
        page.sync_state(&mut self.state)?;
        let origin = page.url().origin();
        for (index, source) in (0u32..).zip(sources) {
            let Ok(url) = Url::parse(&source) else {
                continue;
            };
            let Ok(walk) = walk_redirects_with_origin(
                url,
                self.state.cookies_mut(),
                &self.transport,
                Some(&origin),
            )
            .await
            else {
                continue;
            };
            let content_type = content_type(&walk.response).to_owned();
            let mime = content_type.split(';').next().unwrap_or("").trim();
            if !walk.response.is_success()
                || (!mime.is_empty() && !mime.eq_ignore_ascii_case("text/html"))
                || has_embedding_restriction(&walk.response)
            {
                continue;
            }
            page.install_iframe_content(
                index,
                walk.final_url.into(),
                content_type,
                walk.response.body,
            )?;
        }
        Ok(())
    }
}

fn content_type(response: &HttpResponse) -> &str {
    response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map_or("", |(_, value)| value.as_str())
}

fn has_embedding_restriction(response: &HttpResponse) -> bool {
    // Leave policy-bearing child documents unexposed until the frame policy
    // evaluator is wired in. SAMEORIGIN is satisfied by the redirect walk.
    response.headers.iter().any(|(name, value)| {
        if name.eq_ignore_ascii_case("x-frame-options") {
            return !value.trim().eq_ignore_ascii_case("sameorigin");
        }
        name.eq_ignore_ascii_case("content-security-policy")
            && value.split([';', ',']).any(|directive| {
                directive
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|name| {
                        name.eq_ignore_ascii_case("frame-ancestors")
                            || name.eq_ignore_ascii_case("sandbox")
                    })
            })
    })
}

/// Follow HTTP redirects (`301/302/303/307/308`) up to [`MAX_REDIRECT_HOPS`],
/// attaching `Cookie` headers and recording `Set-Cookie` headers on every hop.
pub(crate) async fn walk_redirects<T: HttpTransport>(
    current: Url,
    cookies: &mut dyn CookieStore,
    transport: &T,
) -> RuntimeResult<WalkResult> {
    walk_redirects_with_origin(current, cookies, transport, None).await
}

async fn walk_redirects_with_origin<T: HttpTransport>(
    mut current: Url,
    cookies: &mut dyn CookieStore,
    transport: &T,
    origin: Option<&Origin>,
) -> RuntimeResult<WalkResult> {
    for hops in 0..=MAX_REDIRECT_HOPS {
        if origin.is_some_and(|origin| {
            !matches!(current.scheme(), "http" | "https") || current.origin() != *origin
        }) {
            return Err(RuntimeError::InvalidUrl(current.into()));
        }
        let cookie_hdr = cookie_header_for_url(cookies, &current)?;
        let resp = transport
            .send(HttpRequest::get(current.clone(), cookie_hdr))
            .await?;

        for raw in &resp.set_cookies {
            apply_set_cookie_header(cookies, raw, &current)?;
        }

        if resp.is_redirect() {
            if let Some(loc) = resp.location.as_deref() {
                if hops == MAX_REDIRECT_HOPS {
                    return Err(RuntimeError::TooManyRedirects {
                        url: current.to_string(),
                        max: MAX_REDIRECT_HOPS,
                    });
                }
                current = current.join(loc)?;
                continue;
            }
        }

        return Ok(WalkResult {
            final_url: current,
            response: resp,
            hops,
        });
    }

    Err(RuntimeError::TooManyRedirects {
        url: current.to_string(),
        max: MAX_REDIRECT_HOPS,
    })
}

#[cfg(test)]
mod tests {
    use std::future::{ready, Ready};
    use std::sync::{Arc, Mutex};

    use snowkite_io::{HttpError, StatusCode};
    use snowkite_state_std::MemoryStateProvider;

    use super::*;

    struct SyncMockTransport<F>(F);

    impl<F> HttpTransport for SyncMockTransport<F>
    where
        F: Fn(HttpRequest) -> Result<HttpResponse, HttpError>,
    {
        type Future<'a>
            = Ready<Result<HttpResponse, HttpError>>
        where
            Self: 'a;

        fn send(&self, request: HttpRequest) -> Self::Future<'_> {
            ready((self.0)(request))
        }
    }

    fn text_response(
        status: StatusCode,
        location: Option<&str>,
        set_cookies: Vec<&str>,
        body: &str,
    ) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            set_cookies: set_cookies.into_iter().map(str::to_owned).collect(),
            location: location.map(str::to_owned),
            body: body.as_bytes().to_vec(),
        }
    }

    #[tokio::test]
    async fn browser_decodes_document_before_parsing_dom_and_inline_scripts() {
        let transport = SyncMockTransport(|req: HttpRequest| {
            let (content_type, body): (&str, &[u8]) = match req.url.path() {
                "/header" => (
                    "text/html; charset=iso-8859-1",
                    b"<meta charset=utf-8><p id=result>\x80</p><script>globalThis.result = '\x80'</script>",
                ),
                "/meta" => (
                    "text/html; charset=unknown",
                    b"<meta charset=shift_jis><p id=result>\x82\xa0</p><script>globalThis.result = '\x82\xa0'</script>",
                ),
                "/bom" => (
                    "text/html; charset=windows-1252",
                    b"\xef\xbb\xbf\xef\xbb\xbf<body id=result><script>globalThis.result = '\xe2\x82\xac'</script>",
                ),
                "/default" => (
                    "text/html",
                    b"<p id=result>\xe2\x82\xac</p><script>globalThis.result = '\xe2\x82\xac'</script>",
                ),
                _ => unreachable!(),
            };
            let mut response = text_response(StatusCode::OK, None, vec![], "");
            response
                .headers
                .push(("Content-Type".into(), content_type.into()));
            response.body = body.to_vec();
            Ok(response)
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);

        for (path, expected) in [
            ("header", "windows-1252|€|€|undefined"),
            ("meta", "Shift_JIS|あ|あ|undefined"),
            ("bom", "UTF-8|\u{feff}|€|undefined"),
            ("default", "UTF-8|€|€|undefined"),
        ] {
            let mut page = browser
                .goto(&format!("https://example.com/{path}"))
                .await
                .unwrap();
            assert_eq!(
                page.eval_to_string(
                    r#"
                    const resultNode = document.getElementById("result") ?? document.body;
                    [
                      document.characterSet,
                      resultNode.firstChild.nodeValue,
                      globalThis.result,
                      typeof __snowkiteInitHooks,
                    ].join("|")
                    "#,
                )
                .unwrap(),
                expected,
            );
        }
    }

    #[tokio::test]
    async fn browser_loads_static_iframe_content_before_returning_the_page() {
        let transport = SyncMockTransport(|req: HttpRequest| {
            let response = match req.url.as_str() {
                "https://example.test/" => text_response(
                    StatusCode::OK,
                    None,
                    vec![],
                    r#"<iframe id="child" src="/redirect"></iframe>
                       <iframe src="https://other.test/" sandbox></iframe>
                       <iframe src="/cross-origin"></iframe>
                       <iframe src="/blocked"></iframe>
                       <script>
                       document.getElementById("child").addEventListener("load", (event) => {
                         globalThis.childLoaded = event.target.contentDocument.body.textContent;
                       });
                       </script>"#,
                ),
                "https://example.test/redirect" => {
                    text_response(StatusCode::FOUND, Some("/child"), vec![], "")
                }
                "https://example.test/cross-origin" => {
                    text_response(StatusCode::FOUND, Some("https://other.test/"), vec![], "")
                }
                "https://example.test/blocked" => {
                    let mut response =
                        text_response(StatusCode::OK, None, vec![], "<p>Blocked</p>");
                    response
                        .headers
                        .push(("X-Frame-Options".into(), "DENY".into()));
                    response
                }
                "https://example.test/child" => {
                    let mut response = text_response(StatusCode::OK, None, vec![], "");
                    response
                        .headers
                        .push(("Content-Type".into(), "text/html; charset=shift_jis".into()));
                    response.body = b"<p>\x82\xa0</p>".to_vec();
                    response
                }
                other => panic!("unexpected iframe request: {other}"),
            };
            Ok(response)
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = browser.goto("https://example.test/").await.unwrap();
        assert_eq!(
            page.eval_to_string(
                r#"
                const frames = document.querySelectorAll("iframe");
                [
                  globalThis.childLoaded,
                  frames[0].contentDocument.characterSet,
                  frames[0].contentWindow.location.href,
                  ...Array.from(frames).slice(1).map(frame => frame.contentDocument === null),
                ].join("|")
                "#,
            )
            .unwrap(),
            "あ|Shift_JIS|https://example.test/child|true|true|true",
        );
    }

    #[tokio::test]
    async fn browser_encodes_link_queries_using_the_document_charset() {
        let transport = SyncMockTransport(|_: HttpRequest| {
            Ok(text_response(
                StatusCode::OK,
                None,
                vec![],
                "<meta charset=shift_jis><a id=link></a>",
            ))
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = browser.goto("https://example.com/").await.unwrap();
        assert_eq!(
            page.eval_to_string(
                r#"
                const link = document.getElementById('link');
                link.href = '/?q=あ&symbol=😀';
                const parsed = new URL(link.href);
                [link.href, link.search, parsed.search, parsed.searchParams.get('q')].join('|');
                "#,
            )
            .unwrap(),
            concat!(
                "https://example.com/?q=%82%A0&symbol=%26%23128512%3B|",
                "?q=%82%A0&symbol=%26%23128512%3B|",
                "?q=%82%A0&symbol=%26%23128512%3B|��",
            )
        );
    }

    #[tokio::test]
    async fn browser_goto_follows_redirect_persists_cookies_and_runs_inline_scripts() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);

        let transport = SyncMockTransport(move |req: HttpRequest| {
            seen_clone
                .lock()
                .unwrap()
                .push((req.url.to_string(), req.cookie_header.clone()));
            if req.url.path() == "/login" {
                Ok(text_response(
                    StatusCode::FOUND,
                    Some("/dashboard"),
                    vec!["sid=secret123; Path=/; HttpOnly", "theme=dark; Path=/"],
                    "",
                ))
            } else {
                let seen_cookie = req.cookie_header.unwrap_or_default();
                let html = format!(
                    concat!(
                        "<!doctype html><html><head><title>Dashboard</title></head>",
                        "<body>",
                        "<div id=\"server-cookie\">{seen_cookie}</div>",
                        "<div id=\"greeting\">initial</div>",
                        "<script>",
                        "const g = document.getElementById('greeting');",
                        "g.textContent = 'js:' + document.cookie;",
                        "</script>",
                        "</body></html>",
                    ),
                    seen_cookie = seen_cookie
                );
                Ok(text_response(StatusCode::OK, None, vec![], &html))
            }
        });

        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = browser.goto("https://a.test/login").await.unwrap();

        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].0, "https://a.test/login");
        assert_eq!(recorded[0].1, None);
        assert_eq!(recorded[1].0, "https://a.test/dashboard");

        assert_eq!(page.url().as_str(), "https://a.test/dashboard");
        assert_eq!(page.title(), "Dashboard");

        let server_seen = page
            .eval_to_string("document.getElementById('server-cookie').textContent")
            .unwrap();
        assert_eq!(server_seen, "sid=secret123; theme=dark");

        let greeting = page
            .eval_to_string("document.getElementById('greeting').textContent")
            .unwrap();
        assert_eq!(greeting, "js:theme=dark");

        assert_eq!(
            browser.state().cookies().get_all_cookies().unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn walk_redirects_enforces_max_redirect_hops() {
        let mut state = MemoryStateProvider::new();
        let transport =
            SyncMockTransport(|_| Ok(text_response(StatusCode::FOUND, Some("/loop"), vec![], "")));
        let err = walk_redirects(
            Url::parse("https://a.test/loop").unwrap(),
            state.cookies_mut(),
            &transport,
        )
        .await
        .err()
        .expect("redirect loop should error");

        assert!(matches!(
            err,
            RuntimeError::TooManyRedirects {
                max: MAX_REDIRECT_HOPS,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn browser_persists_js_cookie_and_storage_writes_across_navigations() {
        let received_cookie: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let received_clone = Arc::clone(&received_cookie);

        let transport = SyncMockTransport(move |req: HttpRequest| {
            if req.url.path() == "/start" {
                Ok(text_response(
                    StatusCode::OK,
                    None,
                    vec!["sid=server; Path=/; HttpOnly"],
                    concat!(
                        "<!doctype html><html><body><script>",
                        "document.cookie = 'js_tok=abc; Path=/';",
                        "document.cookie = 'sid=hacked; Path=/';",
                        "localStorage.setItem('user', 'alice');",
                        "sessionStorage.setItem('tab', '42');",
                        "</script></body></html>",
                    ),
                ))
            } else {
                *received_clone.lock().unwrap() = req.cookie_header;
                Ok(text_response(
                    StatusCode::OK,
                    None,
                    vec![],
                    "<!doctype html><html><body>next</body></html>",
                ))
            }
        });

        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let _page1 = browser.goto("https://a.test/start").await.unwrap();
        let mut page2 = browser.goto("https://a.test/next").await.unwrap();

        assert_eq!(
            received_cookie.lock().unwrap().as_deref(),
            Some("js_tok=abc; sid=server"),
            "JS cookie must be sent and HttpOnly sid must remain intact"
        );
        assert_eq!(
            page2
                .eval_to_string(
                    "localStorage.getItem('user') + '|' + sessionStorage.getItem('tab')"
                )
                .unwrap(),
            "alice|42"
        );
    }

    #[tokio::test]
    async fn browser_loads_external_inline_and_defer_scripts_in_html_order() {
        let script_cookies = Arc::new(Mutex::new(Vec::new()));
        let cookies_clone = Arc::clone(&script_cookies);

        let transport = SyncMockTransport(move |req: HttpRequest| {
            if req.url.path().ends_with(".js") {
                cookies_clone
                    .lock()
                    .unwrap()
                    .push((req.url.to_string(), req.cookie_header.clone()));
            }
            let resp = match req.url.as_str() {
                "https://a.test/app/index.html" => text_response(
                    StatusCode::OK,
                    None,
                    vec!["session=ok; Path=/"],
                    concat!(
                        "<!doctype html><html><head>",
                        "<base href=\"https://a.test/static/\">",
                        "<script>globalThis.log = ['inline-1'];</script>",
                        "<script defer src=\"defer-1.js\"></script>",
                        "<script src=\"old-lib.js\"></script>",
                        "<script src=\"missing.js\"></script>",
                        "<script type=\"module\" src=\"mod.js\"></script>",
                        "</head><body>",
                        "<script>globalThis.log.push('inline-2');</script>",
                        "<script defer src=\"defer-2.js\"></script>",
                        "</body></html>",
                    ),
                ),
                "https://a.test/static/old-lib.js" => text_response(
                    StatusCode::FOUND,
                    Some("/static/lib.js"),
                    vec!["from_script=1; Path=/"],
                    "",
                ),
                "https://a.test/static/lib.js" => text_response(
                    StatusCode::OK,
                    None,
                    vec![],
                    "globalThis.log.push('ext-lib:' + document.cookie);",
                ),
                "https://a.test/static/missing.js" => text_response(
                    StatusCode::NOT_FOUND,
                    None,
                    vec![],
                    "throw new Error('404 body must not execute');",
                ),
                "https://a.test/static/defer-1.js" => text_response(
                    StatusCode::OK,
                    None,
                    vec![],
                    "globalThis.log.push('defer-1');",
                ),
                "https://a.test/static/defer-2.js" => text_response(
                    StatusCode::OK,
                    None,
                    vec![],
                    "globalThis.log.push('defer-2');",
                ),
                other => panic!("unexpected URL fetched: {other}"),
            };
            Ok(resp)
        });

        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = browser.goto("https://a.test/app/index.html").await.unwrap();

        assert_eq!(
            page.eval_to_string("globalThis.log.join('|')").unwrap(),
            "inline-1|ext-lib:from_script=1; session=ok|inline-2|defer-1|defer-2"
        );
        let recorded = script_cookies.lock().unwrap();
        assert_eq!(
            recorded[0],
            (
                "https://a.test/static/old-lib.js".to_string(),
                Some("session=ok".to_string())
            )
        );
        assert!(recorded.iter().all(|(u, _)| !u.ends_with("mod.js")));
    }

    #[tokio::test]
    async fn browser_load_html_with_external_stylesheet_and_image_does_not_panic() {
        let transport = SyncMockTransport(|req: HttpRequest| {
            panic!("unexpected network fetch during load_html: {}", req.url);
        });
        let mut browser = Browser::new(MemoryStateProvider::new(), transport);
        let mut page = browser
            .load_html(
                "https://example.test/page",
                r#"<!doctype html>
                <html>
                  <head>
                    <link rel="stylesheet" href="https://example.test/style.css">
                  </head>
                  <body>
                    <img src="https://example.test/pic.png" alt="pic">
                    <p id="msg">hello</p>
                  </body>
                </html>"#,
            )
            .await
            .unwrap();
        assert_eq!(
            page.eval_to_string("document.getElementById('msg').textContent")
                .unwrap(),
            "hello"
        );
    }
}
