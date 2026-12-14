use snowkite_io::{Clock, HttpTransport};
use snowkite_state::StateProvider;
use snowkite_transport::Port;

use crate::CdpConnection;

/// Start an independent CDP session. The caller owns the transport endpoint.
pub fn spawn_cdp<F, S, T, C>(make_connection: F) -> Port
where
    F: FnOnce() -> CdpConnection<S, T, C> + Send + 'static,
    S: StateProvider + 'static,
    T: HttpTransport + 'static,
    C: Clock + 'static,
{
    let (client, mut worker) = Port::pair();
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async move {
            let mut cdp = make_connection();
            while let Some(raw) = worker.rx.recv().await {
                for frame in cdp.handle_raw(&raw).await {
                    if worker.tx.send(frame.to_json_string()).await.is_err() {
                        return;
                    }
                }
            }
        });
    });
    client
}
