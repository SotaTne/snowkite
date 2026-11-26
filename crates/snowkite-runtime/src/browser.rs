//! High-level [`Browser`] driving HTTP navigation, cookie state, and [`Page`] creation.

use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::redirect::Policy;
use snowkite_state::StateProvider;
use url::Url;

use crate::cookies::{apply_set_cookie_header, cookie_header_for_url, document_cookie_string};
use crate::error::{RuntimeError, RuntimeResult};
use crate::page::Page;

const MAX_REDIRECTS: usize = 10;

struct FetchedDocument {
    final_url: Url,
    html: String,
}

/// Stateless-core browser session parameterized by any [`StateProvider`].
pub struct Browser<S: StateProvider> {
    client: reqwest::Client,
    state: S,
    dom_shim_snapshot: Vec<u8>,
}

impl<S: StateProvider> Browser<S> {
    /// Create a new browser using `state` for persistence and `dom_shim_snapshot`
    /// (produced by [`snowkite_v8::create_js_snapshot`]) for fast page startup.
    pub fn new(state: S, dom_shim_snapshot: Vec<u8>) -> RuntimeResult<Self> {
        // Handle redirects manually so we capture Set-Cookie on every hop and
        // send domain/path-scoped Cookie headers from `StateProvider`.
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent("Snowkite/0.1")
            .build()?;
        Ok(Self {
            client,
            state,
            dom_shim_snapshot,
        })
    }

    pub fn state(&self) -> &S {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut S {
        &mut self.state
    }

    /// Navigate to `url`, following redirects while syncing cookies via `self.state`,
    /// then boot a live [`Page`].
    pub async fn goto(&mut self, url: &str) -> RuntimeResult<Page> {
        let target = Url::parse(url)?;
        let doc = self.fetch_document(target).await?;
        let initial_cookie = document_cookie_string(self.state.cookies(), &doc.final_url)?;
        Page::load(
            doc.final_url,
            &doc.html,
            &initial_cookie,
            self.dom_shim_snapshot.clone(),
        )
    }

    async fn fetch_document(&mut self, mut current: Url) -> RuntimeResult<FetchedDocument> {
        for _ in 0..=MAX_REDIRECTS {
            let mut req = self.client.get(current.clone());
            if let Some(cookie_hdr) = cookie_header_for_url(self.state.cookies(), &current)? {
                req = req.header(COOKIE, cookie_hdr);
            }

            let resp = req.send().await?;

            for val in resp.headers().get_all(SET_COOKIE) {
                if let Ok(raw) = val.to_str() {
                    apply_set_cookie_header(self.state.cookies_mut(), raw, &current)?;
                }
            }

            if resp.status().is_redirection() {
                if let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) {
                    current = current.join(loc)?;
                    continue;
                }
            }

            let html = resp.text().await?;
            return Ok(FetchedDocument {
                final_url: current,
                html,
            });
        }

        Err(RuntimeError::TooManyRedirects {
            url: current.to_string(),
            max: MAX_REDIRECTS,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snowkite_state_std::MemoryStateProvider;
    use snowkite_v8::create_js_snapshot;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_test_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let cookie_hdr = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                        .map(|l| l.split_once(':').map(|(_, v)| v.trim()).unwrap_or(""))
                        .unwrap_or("");

                    let response = if path == "/login" {
                        concat!(
                            "HTTP/1.1 302 Found\r\n",
                            "Location: /dashboard\r\n",
                            "Set-Cookie: sid=secret123; Path=/; HttpOnly\r\n",
                            "Set-Cookie: theme=dark; Path=/\r\n",
                            "Content-Length: 0\r\n",
                            "Connection: close\r\n\r\n",
                        )
                        .to_string()
                    } else {
                        let body = format!(
                            concat!(
                                "<!doctype html><html><head><title>Dashboard</title></head>",
                                "<body>",
                                "<div id=\"server-cookie\">{cookie_hdr}</div>",
                                "<div id=\"greeting\">initial</div>",
                                "<script>",
                                "const g = document.getElementById('greeting');",
                                "g.textContent = 'js:' + document.cookie;",
                                "</script>",
                                "</body></html>",
                            ),
                            cookie_hdr = cookie_hdr
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });

        format!("http://{addr}")
    }

    #[tokio::test]
    async fn browser_goto_follows_redirect_persists_cookies_and_runs_inline_scripts() {
        let bundle_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../js/dom-shim-bundle/dist/dom-shim.bundle.js");
        let bundle_js = std::fs::read_to_string(&bundle_path).unwrap_or_else(|e| {
            panic!(
                "missing dom-shim bundle at {} ({e}); run `pnpm --dir js/dom-shim-bundle run build`",
                bundle_path.display()
            )
        });
        let snapshot = create_js_snapshot(&bundle_js).expect("snapshot should succeed");

        let base_url = spawn_test_server().await;
        let mut browser = Browser::new(MemoryStateProvider::new(), snapshot).unwrap();

        let mut page = browser.goto(&format!("{base_url}/login")).await.unwrap();

        assert_eq!(page.url().path(), "/dashboard");
        assert_eq!(page.title(), "Dashboard");

        let server_seen = page
            .eval_to_string("document.getElementById('server-cookie').textContent")
            .unwrap();
        assert!(
            server_seen.contains("sid=secret123") && server_seen.contains("theme=dark"),
            "unexpected server Cookie header: {server_seen}"
        );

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
}
