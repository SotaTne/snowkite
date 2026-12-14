//! Local `wpt serve` HTTP server lifecycle (localhost-bound, no `/etc/hosts` edits required).
//!
//! `wpt serve` runs each scheme (http, https, ws, ...) in its own subprocess and shuts
//! all of them down as soon as any one exits, so a single failed subserver takes
//! `localhost:8000` with it. This module guards against that in three ways:
//!
//! - Every port is fixed in the config. `wpt serve` resolves an `"auto"` port by binding
//!   port 0 and closing the socket, then binds the port again when the subserver starts.
//!   That port comes from the ephemeral range, which the runner's own client connections
//!   also draw from, so a subserver could lose its port to a test request.
//! - The server counts as ready only once every subserver accepts connections, not just
//!   the HTTP one, so tests do not start while other subservers are still binding.
//! - [`WptServer::exited`] lets the caller notice the server dying mid-run and report an
//!   infrastructure failure instead of a wall of failed tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use snowkite_io::{HttpRequest, HttpTransport};
use snowkite_io_std::ReqwestTransport;
use tokio::net::TcpStream;
use tokio::process::Child;
use tokio::time::{sleep, timeout};
use url::Url;

use crate::infra::{fs as xfs, process, python};

const HOST: &str = "localhost";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// How long the harness may take to arrive. A frozen subserver still accepts
/// connections (the kernel queues them), so only an answer shows it serves.
const HTTP_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const HARNESS_PATH: &str = "/resources/testharness.js";
/// How long `wpt serve` gets to stop its subservers after SIGINT.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// Lines of `wpt-serve.log` shown when the server fails.
const LOG_TAIL_LINES: usize = 40;

/// One scheme `wpt serve` can serve, and the fixed ports it gets.
struct Scheme {
    name: &'static str,
    ports: &'static [u16],
    /// Whether `wpt serve --no-h2` starts it with the flags this runner passes.
    started: bool,
}

/// Every scheme in `wpt serve`'s default config, each with fixed ports below Linux's
/// ephemeral range (32768-60999). `http` and `https` take two ports each, as
/// `wpt serve` asserts. Schemes that are not started still get fixed ports, so
/// enabling one later cannot bring back an `"auto"` port.
const SCHEMES: &[Scheme] = &[
    Scheme {
        name: "http",
        ports: &[8000, 8001],
        started: true,
    },
    Scheme {
        name: "http-local",
        ports: &[8002],
        started: true,
    },
    Scheme {
        name: "http-public",
        ports: &[8003],
        started: true,
    },
    Scheme {
        name: "ws",
        ports: &[8004],
        started: true,
    },
    Scheme {
        name: "https",
        ports: &[8443, 8444],
        started: true,
    },
    Scheme {
        name: "https-local",
        ports: &[8445],
        started: true,
    },
    Scheme {
        name: "https-public",
        ports: &[8446],
        started: true,
    },
    Scheme {
        name: "wss",
        ports: &[8447],
        started: true,
    },
    Scheme {
        name: "webtransport-h3",
        ports: &[8448],
        started: false,
    },
    Scheme {
        name: "websocket-h3",
        ports: &[8449],
        started: false,
    },
    Scheme {
        name: "h2",
        ports: &[9000],
        started: false,
    },
    Scheme {
        name: "dns",
        ports: &[8053],
        started: false,
    },
];

fn http_port() -> u16 {
    SCHEMES[0].ports[0]
}

/// The ports that must accept connections before tests start.
fn started_ports() -> impl Iterator<Item = (&'static str, u16)> {
    SCHEMES
        .iter()
        .filter(|scheme| scheme.started)
        .flat_map(|scheme| scheme.ports.iter().map(move |&port| (scheme.name, port)))
}

/// The `--config` file: localhost hosts, no subdomain check, and every port fixed.
fn config_json() -> Value {
    let ports: Map<String, Value> = SCHEMES
        .iter()
        .map(|scheme| (scheme.name.to_string(), json!(scheme.ports)))
        .collect();
    json!({
        "browser_host": HOST,
        "alternate_hosts": { "alt": "127.0.0.1" },
        "check_subdomains": false,
        "ports": ports,
    })
}

/// A running WPT HTTP server — either launched via `python3 wpt serve` or attached
/// to an external `SNOWKITE_WPT_BASE` URL.
pub struct WptServer {
    base_url: String,
    child: Option<Child>,
    /// The process group `wpt serve` leads. Its subservers stay in it, and in it
    /// they outlive `wpt serve` if only `wpt serve` itself is killed.
    process_group: Option<u32>,
    log_path: Option<PathBuf>,
}

impl WptServer {
    /// Start `python3 wpt serve --no-h2 --config <config_path>` inside `wpt_dir`,
    /// or attach to `SNOWKITE_WPT_BASE` if set in the environment.
    pub async fn start(wpt_dir: &Path, work_dir: &Path) -> Result<Self, String> {
        if let Ok(external_base) = std::env::var("SNOWKITE_WPT_BASE") {
            let trimmed = external_base.trim().trim_end_matches('/').to_string();
            if !trimmed.is_empty() {
                return Ok(Self {
                    base_url: trimmed,
                    child: None,
                    process_group: None,
                    log_path: None,
                });
            }
        }

        // A server already holding a port would answer in place of ours, or make a
        // subserver fail to bind. Either way the run would not measure this server.
        if let Some((scheme, port)) = first_port_in_use(&mut LocalPorts).await {
            return Err(format!(
                "port {port} ({scheme}) is already in use; stop the process holding it \
                 (e.g. another `wpt serve`) and retry"
            ));
        }

        xfs::ensure_dir(work_dir)?;
        let config_path = work_dir.join("wpt-config.json");
        let config = serde_json::to_string_pretty(&config_json())
            .map_err(|e| format!("failed to encode wpt serve config: {e}"))?;
        fs::write(&config_path, config)
            .map_err(|e| format!("failed to write {}: {e}", config_path.display()))?;

        let log_path = work_dir.join("wpt-serve.log");
        let config_str = config_path.to_string_lossy();
        let child = python::spawn_python_logged(
            wpt_dir,
            &["wpt", "serve", "--no-h2", "--config", &config_str],
            &log_path,
        )?;
        if let Some(pgid) = child.id() {
            process::stop_group_on_signal(pgid, SHUTDOWN_GRACE);
        }
        let mut server = Self {
            base_url: format!("http://{HOST}:{}", http_port()),
            process_group: child.id(),
            child: Some(child),
            log_path: Some(log_path),
        };

        match server.wait_until_ready().await {
            Ok(()) => Ok(server),
            Err(err) => {
                let message = server.failure_message(&err);
                server.stop().await;
                Err(message)
            }
        }
    }

    /// Poll until the harness is served over HTTP and every started subserver accepts
    /// connections, failing early if `wpt serve` exits.
    async fn wait_until_ready(&mut self) -> Result<(), String> {
        let harness = HarnessProbe::new(&self.base_url)?;
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        let mut probe = LiveStartup {
            child,
            harness,
            deadline: Instant::now() + STARTUP_TIMEOUT,
        };
        wait_until_ready(&mut probe).await
    }

    /// Whether the launched server still serves: its process runs, every started
    /// subserver accepts connections, and the harness arrives over HTTP. An external
    /// server is not owned by this runner and always counts as healthy.
    pub async fn health(&mut self) -> Result<(), String> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("`python3 wpt serve` exited ({status})"));
        }
        if let Some((scheme, port)) = first_port_down(&mut LocalPorts).await {
            return Err(format!(
                "{scheme} on port {port} stopped accepting connections"
            ));
        }
        if !HarnessProbe::new(&self.base_url)?.served().await {
            return Err(format!(
                "http on port {} did not serve {HARNESS_PATH} within {}s",
                http_port(),
                HTTP_PROBE_TIMEOUT.as_secs()
            ));
        }
        Ok(())
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn is_external(&self) -> bool {
        self.child.is_none()
    }

    /// Resolve once the launched server exits, with a description of how it ended.
    /// Never resolves for an external server, whose lifetime this runner does not own.
    pub async fn exited(&mut self) -> String {
        match self.child.as_mut() {
            Some(child) => match child.wait().await {
                Ok(status) => format!("`python3 wpt serve` exited ({status})"),
                Err(e) => format!("failed to wait for `python3 wpt serve`: {e}"),
            },
            None => std::future::pending().await,
        }
    }

    /// `reason`, followed by the end of `wpt-serve.log` when there is one.
    pub fn failure_message(&self, reason: &str) -> String {
        let Some(log_path) = &self.log_path else {
            return reason.to_string();
        };
        match fs::read_to_string(log_path) {
            Ok(log) => format!(
                "{reason}\n--- last {LOG_TAIL_LINES} line(s) of {} ---\n{}",
                log_path.display(),
                log_tail(&log, LOG_TAIL_LINES)
            ),
            Err(e) => format!("{reason}\n(could not read {}: {e})", log_path.display()),
        }
    }

    /// Stop `wpt serve` and every subserver it started, so none keeps holding a port
    /// after the run. SIGINT lets `wpt serve` shut its subservers down; SIGKILL then
    /// clears whatever is left, including subservers of a `wpt serve` that already died.
    pub async fn stop(mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Some(pgid) = self.process_group {
            process::signal_process_group(pgid, "INT");
            let _ = timeout(SHUTDOWN_GRACE, child.wait()).await;
            process::signal_process_group(pgid, "KILL");
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        process::forget_group_on_signal();
    }
}

/// Accepting connections on a port, as the startup checks see it.
trait PortProbe {
    async fn accepts(&mut self, port: u16) -> bool;
}

/// The real ports on `localhost`.
struct LocalPorts;

impl PortProbe for LocalPorts {
    async fn accepts(&mut self, port: u16) -> bool {
        accepts_connections(port).await
    }
}

/// The first started port something already listens on.
async fn first_port_in_use(ports: &mut impl PortProbe) -> Option<(&'static str, u16)> {
    for (scheme, port) in started_ports() {
        if ports.accepts(port).await {
            return Some((scheme, port));
        }
    }
    None
}

/// The first started port nothing listens on.
async fn first_port_down(ports: &mut impl PortProbe) -> Option<(&'static str, u16)> {
    for (scheme, port) in started_ports() {
        if !ports.accepts(port).await {
            return Some((scheme, port));
        }
    }
    None
}

/// What the startup loop observes in one poll: whether `wpt serve` has exited, which
/// ports accept connections, whether the harness is served, and whether the deadline
/// has passed. The loop keeps nothing between polls, so a test that scripts these
/// observations covers every order in which the real events can happen.
trait StartupProbe: PortProbe {
    fn exited(&mut self) -> Option<String>;
    async fn harness_served(&mut self) -> bool;
    fn timed_out(&self) -> bool;
    async fn pause(&mut self);
}

/// Each poll checks, in order: exit, every started port, the harness, the deadline.
async fn wait_until_ready(probe: &mut impl StartupProbe) -> Result<(), String> {
    loop {
        if let Some(status) = probe.exited() {
            return Err(format!(
                "`python3 wpt serve` exited during startup ({status})"
            ));
        }
        let waiting_for = match first_port_down(probe).await {
            Some((scheme, port)) => format!("{scheme} on port {port}"),
            None if probe.harness_served().await => return Ok(()),
            None => HARNESS_PATH.to_string(),
        };
        if probe.timed_out() {
            return Err(format!(
                "`python3 wpt serve` was not ready within {}s (still waiting for {waiting_for})",
                STARTUP_TIMEOUT.as_secs()
            ));
        }
        probe.pause().await;
    }
}

/// `GET /resources/testharness.js`, bounded by [`HTTP_PROBE_TIMEOUT`].
struct HarnessProbe {
    transport: ReqwestTransport,
    url: Url,
    timeout: Duration,
}

impl HarnessProbe {
    fn new(base_url: &str) -> Result<Self, String> {
        Ok(Self {
            timeout: HTTP_PROBE_TIMEOUT,
            transport: ReqwestTransport::new()
                .map_err(|e| format!("failed to build HTTP client: {e}"))?,
            url: Url::parse(&format!("{base_url}{HARNESS_PATH}"))
                .map_err(|e| format!("invalid probe URL: {e}"))?,
        })
    }

    async fn served(&self) -> bool {
        let request = self
            .transport
            .send(HttpRequest::get(self.url.clone(), None));
        matches!(
            timeout(self.timeout, request).await,
            Ok(Ok(resp)) if resp.status.is_success()
        )
    }
}

/// [`StartupProbe`] over the launched `wpt serve`.
struct LiveStartup<'a> {
    child: &'a mut Child,
    harness: HarnessProbe,
    deadline: Instant,
}

impl PortProbe for LiveStartup<'_> {
    async fn accepts(&mut self, port: u16) -> bool {
        accepts_connections(port).await
    }
}

impl StartupProbe for LiveStartup<'_> {
    fn exited(&mut self) -> Option<String> {
        self.child.try_wait().ok().flatten().map(|s| s.to_string())
    }

    async fn harness_served(&mut self) -> bool {
        self.harness.served().await
    }

    fn timed_out(&self) -> bool {
        Instant::now() >= self.deadline
    }

    async fn pause(&mut self) {
        sleep(POLL_INTERVAL).await;
    }
}

/// Whether something accepts TCP connections on `localhost:port`.
async fn accepts_connections(port: u16) -> bool {
    matches!(
        timeout(CONNECT_TIMEOUT, TcpStream::connect((HOST, port))).await,
        Ok(Ok(_))
    )
}

/// The last `lines` lines of `log`.
fn log_tail(log: &str, lines: usize) -> String {
    let all: Vec<&str> = log.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_fixes_every_port_below_the_ephemeral_range() {
        let config = config_json();
        let ports = config["ports"].as_object().unwrap();
        assert_eq!(ports.len(), SCHEMES.len());
        for (scheme, list) in ports {
            let list = list.as_array().unwrap();
            let expected_len = match scheme.as_str() {
                "http" | "https" => 2,
                _ => 1,
            };
            assert_eq!(list.len(), expected_len, "{scheme}");
            for port in list {
                let port = port
                    .as_u64()
                    .unwrap_or_else(|| panic!("{scheme}: {port} is not a number"));
                assert!(port < 32768, "{scheme}: {port} is in the ephemeral range");
            }
        }
    }

    #[test]
    fn every_started_port_is_distinct() {
        let mut ports: Vec<u16> = started_ports().map(|(_, port)| port).collect();
        let count = ports.len();
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(ports.len(), count);
        assert_eq!(ports[0], http_port());
    }

    #[test]
    fn log_tail_keeps_the_last_lines() {
        assert_eq!(log_tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(log_tail("a\nb", 5), "a\nb");
        assert_eq!(log_tail("", 3), "");
    }

    /// One poll as `wait_until_ready` sees it.
    #[derive(Clone, Copy)]
    struct Poll {
        exited: bool,
        /// The started port that does not accept connections, if any.
        down: Option<u16>,
        harness: bool,
        late: bool,
    }

    const UP: Poll = Poll {
        exited: false,
        down: None,
        harness: true,
        late: false,
    };
    const FIRST_PORT: u16 = 8000;
    const LAST_PORT: u16 = 8447;

    /// Replays one [`Poll`] per iteration and counts what the loop asked for.
    struct Scripted {
        polls: Vec<Poll>,
        at: usize,
        port_checks: usize,
        harness_checks: usize,
    }

    impl Scripted {
        fn new(polls: &[Poll]) -> Self {
            Self {
                polls: polls.to_vec(),
                at: 0,
                port_checks: 0,
                harness_checks: 0,
            }
        }
        fn poll(&self) -> Poll {
            self.polls[self.at]
        }
    }

    impl PortProbe for Scripted {
        async fn accepts(&mut self, port: u16) -> bool {
            self.port_checks += 1;
            self.poll().down != Some(port)
        }
    }

    impl StartupProbe for Scripted {
        fn exited(&mut self) -> Option<String> {
            self.poll().exited.then(|| "exit status: 1".to_string())
        }
        async fn harness_served(&mut self) -> bool {
            self.harness_checks += 1;
            self.poll().harness
        }
        fn timed_out(&self) -> bool {
            self.poll().late
        }
        async fn pause(&mut self) {
            self.at += 1;
            assert!(
                self.at < self.polls.len(),
                "the loop polled past the script"
            );
        }
    }

    /// Every distinct poll the startup loop can observe (enumerated from a model of
    /// the subserver, harness, exit and deadline events), with the decision it must
    /// take. A poll that must retry is followed by a ready poll.
    #[tokio::test]
    async fn wait_until_ready_decides_every_observable_poll() {
        let down = |port| Poll {
            down: Some(port),
            harness: false,
            ..UP
        };
        let late = |poll: Poll| Poll { late: true, ..poll };
        let no_harness = Poll {
            harness: false,
            ..UP
        };
        let cases: [(&str, Poll, Result<usize, &str>); 8] = [
            (
                "exited",
                Poll { exited: true, ..UP },
                Err("exited during startup (exit status: 1)"),
            ),
            ("first port down, in time", down(FIRST_PORT), Ok(1)),
            (
                "first port down, late",
                late(down(FIRST_PORT)),
                Err("still waiting for http on port 8000"),
            ),
            ("last port down, in time", down(LAST_PORT), Ok(1)),
            (
                "last port down, late",
                late(down(LAST_PORT)),
                Err("still waiting for wss on port 8447"),
            ),
            ("all up", UP, Ok(0)),
            ("harness not served, in time", no_harness, Ok(1)),
            (
                "harness not served, late",
                late(no_harness),
                Err("still waiting for /resources/testharness.js"),
            ),
        ];
        for (name, poll, expected) in cases {
            let mut probe = Scripted::new(&[poll, UP]);
            let result = wait_until_ready(&mut probe).await;
            match expected {
                Ok(polls) => {
                    assert_eq!(result, Ok(()), "{name}");
                    assert_eq!(probe.at, polls, "{name}: polls before ready");
                }
                Err(needle) => {
                    let err = result.expect_err(name);
                    assert!(err.contains(needle), "{name}: {err}");
                    assert_eq!(probe.at, 0, "{name}: an error must end the first poll");
                }
            }
        }
    }

    #[tokio::test]
    async fn wait_until_ready_checks_nothing_else_once_exited() {
        let mut probe = Scripted::new(&[Poll { exited: true, ..UP }]);
        assert!(wait_until_ready(&mut probe).await.is_err());
        assert_eq!((probe.port_checks, probe.harness_checks), (0, 0));
    }

    #[tokio::test]
    async fn wait_until_ready_probes_the_harness_only_once_every_port_is_up() {
        let down = Poll {
            down: Some(LAST_PORT),
            ..UP
        };
        let mut probe = Scripted::new(&[down, down, UP]);
        assert_eq!(wait_until_ready(&mut probe).await, Ok(()));
        assert_eq!(probe.at, 2);
        assert_eq!(probe.harness_checks, 1);
    }

    #[tokio::test]
    async fn wait_until_ready_keeps_no_state_between_polls() {
        // A subserver that listened and then went away must be waited for again.
        let mut probe = Scripted::new(&[
            Poll {
                harness: false,
                ..UP
            },
            Poll {
                down: Some(FIRST_PORT),
                late: true,
                ..UP
            },
        ]);
        let err = wait_until_ready(&mut probe).await.unwrap_err();
        assert!(err.contains("http on port 8000"), "{err}");
    }

    /// A listener on an ephemeral port that answers each connection with `reply`,
    /// or never answers when `reply` is `None`, like a frozen subserver.
    async fn listener(reply: Option<&'static str>) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                if let Some(reply) = reply {
                    let mut buf = [0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket.write_all(reply.as_bytes()).await;
                }
                held.push(socket);
            }
        });
        (base, task)
    }

    #[tokio::test]
    async fn harness_probe_gives_up_on_a_server_that_never_answers() {
        let (base, task) = listener(None).await;
        let mut probe = HarnessProbe::new(&base).unwrap();
        probe.timeout = Duration::from_millis(200);
        let served = timeout(Duration::from_secs(5), probe.served())
            .await
            .expect("the probe must return within its own timeout");
        assert!(!served);
        task.abort();
    }

    #[tokio::test]
    async fn harness_probe_accepts_only_a_successful_answer() {
        let ok = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
        let missing = "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        for (reply, expected) in [(ok, true), (missing, false)] {
            let (base, task) = listener(Some(reply)).await;
            assert_eq!(
                HarnessProbe::new(&base).unwrap().served().await,
                expected,
                "{reply}"
            );
            task.abort();
        }
    }

    /// Ports that accept connections, for the pre-start and health checks.
    struct Listening(&'static [u16]);

    impl PortProbe for Listening {
        async fn accepts(&mut self, port: u16) -> bool {
            self.0.contains(&port)
        }
    }

    #[tokio::test]
    async fn first_port_in_use_names_the_scheme_holding_it() {
        assert_eq!(first_port_in_use(&mut Listening(&[])).await, None);
        assert_eq!(
            first_port_in_use(&mut Listening(&[8443, 9000])).await,
            Some(("https", 8443))
        );
        // Ports of schemes that are not started do not block a run.
        assert_eq!(first_port_in_use(&mut Listening(&[9000, 8053])).await, None);
    }

    #[tokio::test]
    async fn first_port_down_names_the_first_scheme_not_listening() {
        let all: Vec<u16> = started_ports().map(|(_, port)| port).collect();
        let all: &'static [u16] = all.leak();
        assert_eq!(first_port_down(&mut Listening(all)).await, None);
        assert_eq!(
            first_port_down(&mut Listening(&all[..all.len() - 1])).await,
            Some(("wss", 8447))
        );
    }

    #[tokio::test]
    async fn exited_reports_a_launched_server_that_stops() {
        let child = tokio::process::Command::new("true").spawn().unwrap();
        let mut server = WptServer {
            base_url: format!("http://{HOST}:{}", http_port()),
            child: Some(child),
            process_group: None,
            log_path: None,
        };
        let reason = timeout(Duration::from_secs(5), server.exited())
            .await
            .expect("a stopped server must be reported");
        assert!(reason.contains("exited"), "{reason}");
    }

    #[tokio::test]
    async fn exited_never_resolves_for_an_external_server() {
        let mut server = WptServer {
            base_url: "http://example.test".to_string(),
            child: None,
            process_group: None,
            log_path: None,
        };
        assert!(timeout(Duration::from_millis(50), server.exited())
            .await
            .is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_ends_every_process_the_server_started() {
        // A parent that leaves a child behind, as `wpt serve` leaves its subservers.
        let child = tokio::process::Command::new("sh")
            .args(["-c", "sleep 60 & sleep 60"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id().unwrap();
        let group_alive = || {
            std::process::Command::new("kill")
                .args(["-0", "--", &format!("-{pgid}")])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        assert!(group_alive());

        let server = WptServer {
            base_url: format!("http://{HOST}:{}", http_port()),
            child: Some(child),
            process_group: Some(pgid),
            log_path: None,
        };
        server.stop().await;

        // A killed orphan lingers as a zombie until its new parent reaps it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while group_alive() && Instant::now() < deadline {
            sleep(Duration::from_millis(50)).await;
        }
        assert!(!group_alive(), "a process of group {pgid} outlived stop()");
    }
}
