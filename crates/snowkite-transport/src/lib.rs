//! Protocol-independent UTF-8 message ports.
#![forbid(unsafe_code)]

use std::io::{self, BufRead, Read, Write};
use std::thread;

use tokio::sync::mpsc;

/// Each direction has its own bounded queue. Dropping the sender closes
/// that direction after any already queued messages have been received.
pub struct Port {
    pub tx: mpsc::Sender<String>,
    pub rx: mpsc::Receiver<String>,
}

impl Port {
    pub fn pair() -> (Self, Self) {
        const CAPACITY: usize = 16;
        let (left_tx, right_rx) = mpsc::channel(CAPACITY);
        let (right_tx, left_rx) = mpsc::channel(CAPACITY);
        (
            Self {
                tx: left_tx,
                rx: left_rx,
            },
            Self {
                tx: right_tx,
                rx: right_rx,
            },
        )
    }
}

/// Run a line-framed protocol over standard I/O, outside an async runtime.
/// EOF closes the request stream but the peer can still finish sending replies.
pub fn serve_stdio(port: Port) -> io::Result<()> {
    serve_lines(io::BufReader::new(io::stdin()), io::stdout().lock(), port)
}

fn serve_lines(
    input: impl BufRead + Send + 'static,
    mut output: impl Write,
    port: Port,
) -> io::Result<()> {
    let Port { tx, mut rx } = port;
    let (done, result) = std::sync::mpsc::channel();
    thread::Builder::new()
        .name("snowkite-input".into())
        .spawn(move || {
            // Publish read errors before closing the request stream.
            let _ = done.send(read_lines(input, &tx));
        })?;
    while let Some(message) = rx.blocking_recv() {
        if message.contains(['\r', '\n']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a single line",
            ));
        }
        writeln!(output, "{message}")?;
        output.flush()?;
    }
    // A disconnected peer must not wait for another line on an open stdin.
    result.try_recv().unwrap_or(Ok(()))
}

fn read_lines(mut input: impl BufRead, tx: &mpsc::Sender<String>) -> io::Result<()> {
    const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
    loop {
        let mut line = String::new();
        let n = input
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if n as u64 > MAX_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "input line too long",
            ));
        }
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        if tx.blocking_send(line).is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drains_notifications_and_replies_after_input_eof() {
        let (transport, mut worker) = Port::pair();
        let task = thread::spawn(move || {
            worker.tx.blocking_send("ready".into()).unwrap();
            assert_eq!(worker.rx.blocking_recv().as_deref(), Some("一"));
            assert_eq!(worker.rx.blocking_recv().as_deref(), Some("two"));
            assert!(worker.rx.blocking_recv().is_none());
            worker.tx.blocking_send("done".into()).unwrap();
        });
        let mut output = Vec::new();
        serve_lines("一\r\ntwo".as_bytes(), &mut output, transport).unwrap();
        task.join().unwrap();
        assert_eq!(output, b"ready\ndone\n");
    }

    #[test]
    fn invalid_utf8_is_reported_even_when_the_peer_closes_on_eof() {
        let (transport, mut worker) = Port::pair();
        let task = thread::spawn(move || {
            assert!(worker.rx.blocking_recv().is_none());
            drop(worker.tx);
        });
        let error = serve_lines(&b"\xff\n"[..], io::sink(), transport).unwrap_err();
        task.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
