//! One JSON CDP message per line. Only connect trusted local clients.
use snowkite_cdp::{spawn_cdp, CdpConnection};
use snowkite_io_std::{ReqwestTransport, TokioClock};
use snowkite_runtime::Browser;
use snowkite_state_std::MemoryStateProvider;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let transport = ReqwestTransport::new()?;
    let port = spawn_cdp(move || {
        let browser = Browser::new(MemoryStateProvider::new(), transport);
        CdpConnection::new(browser, TokioClock::new())
    });
    snowkite_transport::serve_stdio(port)?;
    Ok(())
}
