//! Regression drills for the two lifecycle timeouts: the request-body
//! read ceiling (slowloris bodies must get a 408) and the response-stream
//! idle watchdog (a stalled upstream must truncate the stream). The body
//! drill runs against a real listener via `h2c::serve_listener`; the
//! response drill drives `handle_request` in-process, mirroring the
//! harness patterns of `pipeline::tests` and `h2c`'s own tests.

use super::handle_request;
use crate::testutil::{boot_state, TmpDir};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

/// Boot the standard config with one extra `[server]` knob and the peer
/// pointed at `upstream_port`.
fn config_with(dir: &TmpDir, server_line: &str, upstream_port: u16) -> String {
    dir.standard_config()
        .replace("[server]\n", &format!("[server]\n{server_line}\n"))
        .replace("127.0.0.1:9001", &format!("127.0.0.1:{upstream_port}"))
}

/// Bind port 0 and serve the real router on it; returns the bound address
/// (dropping the returned sender stops the accept loop).
async fn spawn_gateway(dir: &TmpDir) -> (std::net::SocketAddr, watch::Sender<bool>) {
    let state = boot_state(dir);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = watch::channel(false);
    tokio::spawn(crate::h2c::serve_listener(
        crate::app::router(state),
        listener,
        false,
        rx,
        crate::h2c::conn_timeouts(),
        crate::shutdown::new_signal().in_flight,
        0,
    ));
    (addr, tx)
}

/// A request head that promises a 10-byte body the client never sends.
const SLOWLORIS_HEAD: &[u8] = b"POST / HTTP/1.1\r\nHost: gw\r\nContent-Length: 10\r\n\r\n";

#[tokio::test]
async fn stalled_request_body_gets_408_within_the_ceiling() {
    let dir = TmpDir::new("body-timeout");
    dir.write_config(&config_with(&dir, "client_body_timeout_ms = 300", 9001));
    let (addr, _tx) = spawn_gateway(&dir).await;

    let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    sock.write_all(SLOWLORIS_HEAD).await.unwrap();
    let mut buf = vec![0u8; 1024];
    let n = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf))
        .await
        .expect("the 408 must arrive within the 2s test ceiling")
        .expect("socket read");
    let head = String::from_utf8_lossy(&buf[..n]);
    assert!(
        head.starts_with("HTTP/1.1 408"),
        "expected 408, got: {head}"
    );
}

/// Positive control: a body that arrives inside the ceiling is served
/// normally (the timeout wraps, it does not truncate fast bodies).
#[tokio::test]
async fn prompt_request_body_survives_the_ceiling() {
    let upstream = crate::testutil::spawn_echo_upstream().await;
    let dir = TmpDir::new("body-timeout-ok");
    dir.write_config(&config_with(&dir, "client_body_timeout_ms = 300", upstream));
    let (addr, _tx) = spawn_gateway(&dir).await;

    let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    sock.write_all(SLOWLORIS_HEAD).await.unwrap();
    sock.write_all(b"0123456789").await.unwrap();
    let mut buf = vec![0u8; 1024];
    let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf))
        .await
        .expect("the response must arrive within 5s")
        .expect("socket read");
    let head = String::from_utf8_lossy(&buf[..n]);
    assert!(
        head.starts_with("HTTP/1.1 200"),
        "expected 200, got: {head}"
    );
}

/// Upstream that answers a valid head plus a partial body and then stalls
/// forever: the remaining bytes never arrive.
async fn spawn_stalling_upstream() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        let mut head = Vec::new();
        let mut buf = [0u8; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match sock.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => head.extend_from_slice(&buf[..n]),
            }
        }
        // 5 of the promised 100 body bytes, then nothing ever again.
        let resp = "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nhello";
        let _ = sock.write_all(resp.as_bytes()).await;
        let mut park = [0u8; 64];
        let _ = sock.read(&mut park).await;
    });
    port
}

#[tokio::test]
async fn stalled_upstream_response_is_truncated_by_idle_watchdog() {
    let upstream = spawn_stalling_upstream().await;
    let dir = TmpDir::new("resp-idle");
    dir.write_plugin("probe.wasm", crate::testutil::OK_WAT.as_bytes());
    dir.write_config(&config_with(
        &dir,
        "response_idle_timeout_ms = 200",
        upstream,
    ));
    let state = boot_state(&dir);

    let req = hyper::Request::builder()
        .uri("/")
        .body(axum::body::Body::empty())
        .unwrap();
    let (resp, _) = handle_request(state.clone(), "127.0.0.1:40021".parse().unwrap(), req).await;
    assert_eq!(resp.status(), 200);
    // The first 5 bytes arrive, then the stream stalls: the watchdog must
    // surface a body error within the ceiling, not hang the consumer.
    let drained = tokio::time::timeout(
        Duration::from_secs(2),
        axum::body::to_bytes(resp.into_body(), usize::MAX),
    )
    .await
    .expect("the watchdog must fire within the 2s test ceiling");
    match drained {
        Ok(bytes) => panic!("expected a truncation error, got {bytes:?}"),
        Err(e) => assert!(
            e.to_string().to_ascii_lowercase().contains("stalled"),
            "error must name the stall: {e}"
        ),
    }
    // The watchdog finalized the session like a stream error: the log
    // phase ran exactly once even though the stream never ended cleanly.
    let phases = state.metrics.snapshot().phases;
    assert_eq!(phases["log"].count, 1, "{phases:?}");
}
