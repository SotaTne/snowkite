//! High-level [`Browser`] driving HTTP navigation, cookie state, and [`Page`] creation.

use std::future::Future;

use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::redirect::Policy;
use reqwest::StatusCode;
use snowkite_state::{CookieStore, StateProvider};
use url::Url;

use crate::cookies::{apply_set_cookie_header, cookie_header_for_url};
use crate::error::{RuntimeError, RuntimeResult};
use crate::page::Page;
use crate::scripts::{order_for_execution, scan_classic_scripts, ScriptSource};

/// Matches WHATWG Fetch and Kitesurf's `MAX_REDIRECT_HOPS`.
pub const MAX_REDIRECT_HOPS: usize = 20;

/// Single-hop HTTP response consumed by [`walk_redirects`].
pub(crate) struct HopResponse {
    pub status: StatusCode,
    pub location: Option<String>,
    pub set_cookies: Vec<String>,
    pub body: String,
}

/// Final outcome of [`walk_redirects`].
pub(crate) struct WalkResult {
    pub final_url: Url,
    pub status: StatusCode,
    pub body: String,
    #[allow(dead_code)]
    pub hops: usize,
}

/// Stateless-core browser session parameterized by any [`StateProvider`].
pub struct Browser<S: StateProvider> {
    client: reqwest::Client,
    state: S,
}

impl<S: StateProvider> Browser<S> {
    /// Create a new browser using `state` for persistence.
    pub fn new(state: S) -> RuntimeResult<Self> {
        // Handle redirects manually so each hop applies cookie policy via `StateProvider`.
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent("Snowkite/0.1")
            .build()?;
        Ok(Self { client, state })
    }

    pub fn state(&self) -> &S {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut S {
        &mut self.state
    }

    pub(crate) fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Navigate to `url`, following redirects while syncing cookies via `self.state`,
    /// then boot a live [`Page`].
    pub async fn goto(&mut self, url: &str) -> RuntimeResult<Page> {
        let client = self.client.clone();
        self.goto_with(url, move |hop_url, cookie_hdr| {
            let client = client.clone();
            async move { send_reqwest(&client, hop_url, cookie_hdr).await }
        })
        .await
    }

    /// Core navigation pipeline parameterized by a single-hop `fetch_hop` closure
    /// (mirrors Kitesurf's `walkRedirects({ fetchHop })` design for zero-I/O testing).
    pub(crate) async fn goto_with<F, Fut>(
        &mut self,
        url: &str,
        mut fetch_hop: F,
    ) -> RuntimeResult<Page>
    where
        F: FnMut(Url, Option<String>) -> Fut,
        Fut: Future<Output = RuntimeResult<HopResponse>>,
    {
        let target = Url::parse(url)?;
        let walk = walk_redirects(target, self.state.cookies_mut(), &mut fetch_hop).await?;
        let mut page = Page::init_with_state(walk.final_url, &walk.body, &self.state)?;

        let scripts = order_for_execution(scan_classic_scripts(&walk.body, page.url()));
        for script in scripts {
            match script.source {
                ScriptSource::Inline(code) => {
                    page.eval_to_string(&code)?;
                }
                ScriptSource::External(script_url) => {
                    let fetched =
                        walk_redirects(script_url, self.state.cookies_mut(), &mut fetch_hop)
                            .await?;
                    if fetched.status.is_success() && !fetched.body.trim().is_empty() {
                        page.refresh_cookie_string(&self.state)?;
                        page.eval_to_string(&fetched.body)?;
                    }
                }
            }
        }

        page.sync_state(&mut self.state)?;
        Ok(page)
    }
}

/// Follow HTTP redirects (`301/302/303/307/308`) up to [`MAX_REDIRECT_HOPS`],
/// attaching `Cookie` headers and recording `Set-Cookie` headers on every hop.
pub(crate) async fn walk_redirects<F, Fut>(
    mut current: Url,
    cookies: &mut dyn CookieStore,
    mut fetch_hop: F,
) -> RuntimeResult<WalkResult>
where
    F: FnMut(Url, Option<String>) -> Fut,
    Fut: Future<Output = RuntimeResult<HopResponse>>,
{
    for hops in 0..=MAX_REDIRECT_HOPS {
        let cookie_hdr = cookie_header_for_url(cookies, &current)?;
        let resp = fetch_hop(current.clone(), cookie_hdr).await?;

        for raw in &resp.set_cookies {
            apply_set_cookie_header(cookies, raw, &current)?;
        }

        if is_redirect_status(resp.status) {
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
            status: resp.status,
            body: resp.body,
            hops,
        });
    }

    Err(RuntimeError::TooManyRedirects {
        url: current.to_string(),
        max: MAX_REDIRECT_HOPS,
    })
}

pub(crate) fn is_redirect_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

async fn send_reqwest(
    client: &reqwest::Client,
    url: Url,
    cookie_hdr: Option<String>,
) -> RuntimeResult<HopResponse> {
    let mut req = client.get(url);
    if let Some(hdr) = cookie_hdr {
        req = req.header(COOKIE, hdr);
    }

    let resp = req.send().await?;
    let status = resp.status();
    let location = resp
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let set_cookies = resp
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    let body = resp.text().await?;

    Ok(HopResponse {
        status,
        location,
        set_cookies,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use snowkite_state_std::MemoryStateProvider;

    #[tokio::test]
    async fn browser_goto_follows_redirect_persists_cookies_and_runs_inline_scripts() {
        let mut seen = Vec::new();
        let mut browser = Browser::new(MemoryStateProvider::new()).unwrap();

        let mut page = browser
            .goto_with("https://a.test/login", |url, cookie_hdr| {
                seen.push((url.to_string(), cookie_hdr.clone()));
                let resp = if url.path() == "/login" {
                    HopResponse {
                        status: StatusCode::FOUND,
                        location: Some("/dashboard".to_string()),
                        set_cookies: vec![
                            "sid=secret123; Path=/; HttpOnly".to_string(),
                            "theme=dark; Path=/".to_string(),
                        ],
                        body: String::new(),
                    }
                } else {
                    let seen_cookie = cookie_hdr.unwrap_or_default();
                    HopResponse {
                        status: StatusCode::OK,
                        location: None,
                        set_cookies: Vec::new(),
                        body: format!(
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
                        ),
                    }
                };
                async move { Ok(resp) }
            })
            .await
            .unwrap();

        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, "https://a.test/login");
        assert_eq!(seen[0].1, None);
        assert_eq!(seen[1].0, "https://a.test/dashboard");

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

        let greeting_id = page.dom().get_element_by_id("greeting");
        assert!(greeting_id >= 0);
        assert_eq!(page.dom().text_content(greeting_id as u32), "js:theme=dark");

        assert_eq!(
            browser.state().cookies().get_all_cookies().unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn walk_redirects_enforces_max_redirect_hops() {
        let mut state = MemoryStateProvider::new();
        let err = walk_redirects(
            Url::parse("https://a.test/loop").unwrap(),
            state.cookies_mut(),
            |_, _| async {
                Ok(HopResponse {
                    status: StatusCode::FOUND,
                    location: Some("/loop".to_string()),
                    set_cookies: Vec::new(),
                    body: String::new(),
                })
            },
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
        let mut browser = Browser::new(MemoryStateProvider::new()).unwrap();

        // Navigation 1: server sets HttpOnly `sid`; JS writes `js_tok`, attempts to
        // overwrite `sid` (must be ignored), and writes localStorage / sessionStorage.
        let _page1 = browser
            .goto_with("https://a.test/start", |_, _| async {
                Ok(HopResponse {
                    status: StatusCode::OK,
                    location: None,
                    set_cookies: vec!["sid=server; Path=/; HttpOnly".to_string()],
                    body: concat!(
                        "<!doctype html><html><body><script>",
                        "document.cookie = 'js_tok=abc; Path=/';",
                        "document.cookie = 'sid=hacked; Path=/';",
                        "localStorage.setItem('user', 'alice');",
                        "sessionStorage.setItem('tab', '42');",
                        "</script></body></html>",
                    )
                    .to_string(),
                })
            })
            .await
            .unwrap();

        // Navigation 2: verify HTTP Cookie header and seeded Web Storage.
        let mut received_cookie = None;
        let mut page2 = browser
            .goto_with("https://a.test/next", |_, cookie_hdr| {
                received_cookie = cookie_hdr;
                async {
                    Ok(HopResponse {
                        status: StatusCode::OK,
                        location: None,
                        set_cookies: Vec::new(),
                        body: "<!doctype html><html><body>next</body></html>".to_string(),
                    })
                }
            })
            .await
            .unwrap();

        assert_eq!(
            received_cookie.as_deref(),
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
        let mut browser = Browser::new(MemoryStateProvider::new()).unwrap();
        let mut script_cookies = Vec::new();

        let mut page = browser
            .goto_with("https://a.test/app/index.html", |url, cookie_hdr| {
                if url.path().ends_with(".js") {
                    script_cookies.push((url.to_string(), cookie_hdr.clone()));
                }
                let resp = match url.as_str() {
                    "https://a.test/app/index.html" => HopResponse {
                        status: StatusCode::OK,
                        location: None,
                        set_cookies: vec!["session=ok; Path=/".to_string()],
                        body: concat!(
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
                        )
                        .to_string(),
                    },
                    "https://a.test/static/old-lib.js" => HopResponse {
                        status: StatusCode::FOUND,
                        location: Some("/static/lib.js".to_string()),
                        set_cookies: vec!["from_script=1; Path=/".to_string()],
                        body: String::new(),
                    },
                    "https://a.test/static/lib.js" => HopResponse {
                        status: StatusCode::OK,
                        location: None,
                        set_cookies: Vec::new(),
                        body: "globalThis.log.push('ext-lib:' + document.cookie);".to_string(),
                    },
                    "https://a.test/static/missing.js" => HopResponse {
                        status: StatusCode::NOT_FOUND,
                        location: None,
                        set_cookies: Vec::new(),
                        body: "throw new Error('404 body must not execute');".to_string(),
                    },
                    "https://a.test/static/defer-1.js" => HopResponse {
                        status: StatusCode::OK,
                        location: None,
                        set_cookies: Vec::new(),
                        body: "globalThis.log.push('defer-1');".to_string(),
                    },
                    "https://a.test/static/defer-2.js" => HopResponse {
                        status: StatusCode::OK,
                        location: None,
                        set_cookies: Vec::new(),
                        body: "globalThis.log.push('defer-2');".to_string(),
                    },
                    other => panic!("unexpected URL fetched: {other}"),
                };
                async move { Ok(resp) }
            })
            .await
            .unwrap();

        assert_eq!(
            page.eval_to_string("globalThis.log.join('|')").unwrap(),
            "inline-1|ext-lib:from_script=1; session=ok|inline-2|defer-1|defer-2"
        );
        // Verify cookies were sent to external script requests and `mod.js` was never fetched.
        assert_eq!(
            script_cookies[0],
            (
                "https://a.test/static/old-lib.js".to_string(),
                Some("session=ok".to_string())
            )
        );
        assert!(script_cookies.iter().all(|(u, _)| !u.ends_with("mod.js")));
    }
}
