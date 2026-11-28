//! Phase 2 gates: one shared embed worker for N workspaces + index L2 cooling.
//!
//! `harness = false` on purpose: the broker spawns `current_exe() embed-worker`,
//! so this same binary doubles as a deterministic hash-embedder worker (no
//! ONNX, no network, no process-global env mutation).

use std::io::Write as _;
use std::time::{Duration, Instant};

use litecode::engines::code_search::Embedder as _;
use litecode::engines::embed_service::{EmbedBroker, RemoteEmbedder};

fn main() {
    if std::env::args().nth(1).as_deref() == Some("embed-worker") {
        run_worker();
    }
    // Declared once: printed counts are the gate evidence.
    let cases: [(&str, fn()); 2] = [
        (
            "shared_embed_broker_single_worker_auth_and_idle_reclaim",
            shared_embed_broker_single_worker_auth_and_idle_reclaim,
        ),
        (
            "index_cooling_keeps_hits_identical_after_rewarm",
            index_cooling_keeps_hits_identical_after_rewarm,
        ),
    ];
    let mut failed = 0;
    for (name, case) in cases {
        print!("test {name} ... ");
        let _ = std::io::stdout().flush();
        match std::panic::catch_unwind(case) {
            Ok(()) => println!("ok"),
            Err(_) => {
                println!("FAILED");
                failed += 1;
            }
        }
    }
    println!(
        "test result: {}. {} passed; {failed} failed",
        if failed == 0 { "ok" } else { "FAILED" },
        cases.len() - failed
    );
    std::process::exit(if failed == 0 { 0 } else { 1 });
}

/// Stand-in `embed-worker`: same wire protocol, no ORT, no model files.
fn run_worker() -> ! {
    use litecode::engines::code_search::{HashEmbedder, PIPELINE_VERSION};
    use litecode::engines::embed_service::protocol::{read_line, write_line};
    use litecode::engines::embed_service::{HandshakeInfo, Request, Response};

    let mut embedder = HashEmbedder;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    loop {
        let req = match read_line::<_, Request>(&mut reader) {
            Ok(Some(req)) => req,
            Ok(None) | Err(_) => break,
        };
        let (resp, stop) = match req {
            Request::Handshake { .. } => (
                Response::Handshake {
                    info: HandshakeInfo {
                        embedder_id: embedder.embedder_id().to_string(),
                        inference_device: embedder.inference_device().to_string(),
                        pipeline_version: PIPELINE_VERSION,
                    },
                },
                false,
            ),
            Request::EmbedBatch { texts, .. } => (
                match embedder.embed_batch(&texts) {
                    Ok(vectors) => Response::Embeddings { vectors },
                    Err(e) => Response::Error {
                        message: e.to_string(),
                    },
                },
                false,
            ),
            Request::Shutdown { .. } => (Response::Ok, true),
        };
        if write_line(&mut writer, &resp).is_err() || stop {
            break;
        }
    }
    std::process::exit(0);
}

fn shared_embed_broker_single_worker_auth_and_idle_reclaim() {
    let broker = EmbedBroker::new_with_idle_ttl(Duration::from_secs(1)).expect("broker");
    let (addr, token) = broker.endpoint();

    assert_eq!(broker.spawn_count(), 0, "lazy boot: no worker yet");
    assert!(broker.worker_pid().is_none(), "lazy boot: no worker pid");

    let rejected = RemoteEmbedder::connect(&addr, "wrong-token");
    assert!(rejected.is_err(), "invalid token must be rejected");
    assert_eq!(broker.spawn_count(), 0, "rejected auth never spawns");

    let mut ws_a = RemoteEmbedder::connect(&addr, &token).expect("workspace A connect");
    let mut ws_b = RemoteEmbedder::connect(&addr, &token).expect("workspace B connect");
    for client in [&ws_a, &ws_b] {
        assert!(!client.embedder_id().is_empty(), "handshake embedder id");
        assert!(client.pipeline_version() > 0, "handshake pipeline version");
    }

    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            let one = ws_a.embed_one("shared broker probe").expect("A embed_one");
            let many = ws_a
                .embed_batch(&["alpha".to_string(), "beta".to_string()])
                .expect("A embed_batch");
            (one, many)
        });
        let b = scope.spawn(|| {
            let many = ws_b
                .embed_batch(&["gamma".to_string()])
                .expect("B embed_batch");
            let one = ws_b.embed_one("shared broker probe").expect("B embed_one");
            (one, many)
        });
        (a.join().expect("join A"), b.join().expect("join B"))
    });
    assert_eq!(a.0, b.0, "same text ⇒ same vector across workspaces");
    assert_eq!(a.1.len(), 2);
    assert_eq!(b.1.len(), 1);
    assert_eq!(broker.spawn_count(), 1, "two workspaces share ONE worker");
    assert!(broker.worker_pid().is_some(), "worker is alive while in use");

    let deadline = Instant::now() + Duration::from_secs(8);
    while broker.worker_pid().is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(broker.worker_pid().is_none(), "idle TTL reclaims the worker");
    assert_eq!(broker.spawn_count(), 1, "idle exit is not a respawn");

    let rewarmed = ws_a.embed_one("shared broker probe").expect("re-warm");
    assert_eq!(rewarmed, a.0, "re-warm returns the identical vector");
    assert_eq!(broker.spawn_count(), 2, "transparent re-spawn");
    assert!(broker.worker_pid().is_some(), "re-warmed worker is alive");

    // Unauthenticated Shutdown must be rejected before it reaches the worker.
    let pid_before = broker.worker_pid();
    let mut sock = std::net::TcpStream::connect(&addr).expect("auth probe connect");
    sock.set_read_timeout(Some(Duration::from_secs(10))).ok();
    litecode::engines::embed_service::protocol::write_line(
        &mut sock,
        &litecode::engines::embed_service::Request::Shutdown {
            token: Some("wrong-token".to_string()),
        },
    )
    .expect("write shutdown probe");
    let mut reader = std::io::BufReader::new(sock);
    let reply = litecode::engines::embed_service::protocol::read_line::<
        _,
        litecode::engines::embed_service::Response,
    >(&mut reader);
    assert!(
        matches!(reply, Ok(None) | Err(_)),
        "bad token shutdown is rejected, got {reply:?}"
    );
    assert_eq!(
        broker.worker_pid(),
        pid_before,
        "rejected shutdown keeps the live worker"
    );

    let started = Instant::now();
    broker.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown returns promptly"
    );
    assert!(broker.worker_pid().is_none(), "shutdown kills the worker");
}

fn index_cooling_keeps_hits_identical_after_rewarm() {
    use litecode::engines::code_search::{
        CodeSearchRuntime, HashEmbedder, index_workspace_blocking, search,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    std::fs::write(
        root.join("alpha.rs"),
        "pub fn shared_broker_probe() -> u32 {\n    41 + 1\n}\n",
    )
    .expect("write alpha");
    std::fs::write(root.join("beta.rs"), "pub fn unrelated_helper() {}\n").expect("write beta");

    let index = index_workspace_blocking(root, Box::new(HashEmbedder)).expect("index workspace");
    let runtime = CodeSearchRuntime::new(
        root.to_path_buf(),
        index,
        Some(Box::new(HashEmbedder)),
        None,
    );

    let before = search(&runtime, "shared_broker_probe", None, 5).expect("search before cool");
    assert!(!before.is_empty(), "warm index must return a hit");

    assert!(runtime.cool_index_now(), "L2 IndexCold unloads the RAM index");

    let after = search(&runtime, "shared_broker_probe", None, 5).expect("search after cool");
    assert!(!after.is_empty(), "cooled index re-warms transparently");
    assert_eq!(
        format!("{before:?}"),
        format!("{after:?}"),
        "cool → warm returns the exact same hits"
    );
}
