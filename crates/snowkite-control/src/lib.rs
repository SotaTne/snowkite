//! Page targets shared by browser control protocols.
#![forbid(unsafe_code)]

use snowkite_io::{Clock, HttpTransport};
use snowkite_runtime::{run_until_idle, Browser, EventLoopOptions, Page, RuntimeResult};
use snowkite_state::StateProvider;
use url::Url;

pub const ABOUT_BLANK: &str = "about:blank";

/// A stable identity across document replacements. A failed navigation leaves
/// the target open without a document, so the caller can navigate it again.
pub struct PageTarget {
    id: String,
    page: Option<Page>,
}

impl PageTarget {
    pub fn new(id: String, page: Page) -> Self {
        Self {
            id,
            page: Some(page),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }

    pub fn page_mut(&mut self) -> Option<&mut Page> {
        self.page.as_mut()
    }

    pub fn url(&self) -> &str {
        self.page().map(|p| p.url().as_str()).unwrap_or(ABOUT_BLANK)
    }

    pub async fn navigate<S: StateProvider, T: HttpTransport>(
        &mut self,
        browser: &mut Browser<S, T>,
        clock: &impl Clock,
        options: EventLoopOptions,
        url: &str,
    ) -> RuntimeResult<()> {
        self.page = None;
        self.page = Some(load_page(browser, clock, options, url).await?);
        Ok(())
    }

    pub async fn set_content<S: StateProvider, T: HttpTransport>(
        &mut self,
        browser: &mut Browser<S, T>,
        clock: &impl Clock,
        options: EventLoopOptions,
        html: &str,
    ) -> RuntimeResult<()> {
        let base = self.url().to_owned();
        self.page = None;
        let mut page = browser.load_html(&base, html).await?;
        run_until_idle(browser, clock, &mut page, options).await?;
        self.page = Some(page);
        Ok(())
    }
}

/// Load the initial document before allocating a target ID.
pub async fn load_page<S: StateProvider, T: HttpTransport>(
    browser: &mut Browser<S, T>,
    clock: &impl Clock,
    options: EventLoopOptions,
    url: &str,
) -> RuntimeResult<Page> {
    if url == ABOUT_BLANK {
        return Page::load_with_state(
            Url::parse(ABOUT_BLANK).expect("valid about:blank URL"),
            "<!doctype html><html><body></body></html>",
            browser.state(),
        );
    }
    let mut page = browser.goto(url).await?;
    run_until_idle(browser, clock, &mut page, options).await?;
    Ok(page)
}
