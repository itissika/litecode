use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use litecode_lsp::ipc::BoxFuture;
use litecode_lsp::ops::{
    shape_diagnostics, shape_hover, shape_locations, shape_symbols, validate_position_on_file,
};
use litecode_lsp::{
    AttachConfig, AttachOrEmbedLsp, DiagnosticItem, DiscoveryRecord, EmbeddedLsp, Error,
    HubResolverHandler, IndexReadiness, LocationItem, LspHub, LspIpcClient, LspIpcServer,
    LspQueryRequest, LspQueryResponse, LspToolOutput, LspWorkspaceHandler, Result,
    post_write_diagnostics_on_hub,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct MockHandler {
    delay_by_query: MutexMap,
    observed_cancel: Arc<AtomicBool>,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
    warm_error_block: Arc<std::sync::Mutex<Option<String>>>,
}

type MutexMap = Arc<std::sync::Mutex<HashMap<String, Duration>>>;

impl MockHandler {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            delay_by_query: Arc::new(std::sync::Mutex::new(HashMap::new())),
            observed_cancel: Arc::new(AtomicBool::new(false)),
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: Arc::new(AtomicUsize::new(0)),
            warm_error_block: Arc::new(std::sync::Mutex::new(None)),
        })
    }

    fn set_delay(&self, key: &str, d: Duration) {
        self.delay_by_query
            .lock()
            .unwrap()
            .insert(key.to_string(), d);
    }

    fn set_warm_error(&self, block: Option<&str>) {
        *self.warm_error_block.lock().unwrap() = block.map(str::to_string);
    }
}

impl LspWorkspaceHandler for MockHandler {
    fn post_write<'a>(
        &'a self,
        _workspace_root: &'a Path,
        path: &'a Path,
        _content: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Vec<DiagnosticItem>> {
        let block = self.warm_error_block.lock().unwrap().clone();
        let display = path.to_string_lossy().replace('\\', "/");
        Box::pin(async move {
            match block {
                Some(text) => vec![DiagnosticItem {
                    severity: "error".into(),
                    path: display,
                    line: 2,
                    character: 1,
                    message: text,
                    source: Some("rustc".into()),
                    code: Some("E0425".into()),
                }],
                None => Vec::new(),
            }
        })
    }

    fn query<'a>(
        &'a self,
        _workspace_root: &'a Path,
        req: LspQueryRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LspQueryResponse>> {
        let delay = match &req {
            LspQueryRequest::WorkspaceSymbol { query, .. } => {
                self.delay_by_query.lock().unwrap().get(query).copied()
            }
            _ => None,
        };
        let observed_cancel = Arc::clone(&self.observed_cancel);
        let in_flight = Arc::clone(&self.in_flight);
        let max_in_flight = Arc::clone(&self.max_in_flight);

        Box::pin(async move {
            let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            max_in_flight.fetch_max(cur, Ordering::SeqCst);

            struct DropGuard(Arc<AtomicUsize>);
            impl Drop for DropGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _guard = DropGuard(in_flight);

            if let Some(d) = delay {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        observed_cancel.store(true, Ordering::SeqCst);
                        return Err(Error::Cancelled("handler cancelled".into()));
                    }
                    _ = tokio::time::sleep(d) => {}
                }
            }

            match req {
                LspQueryRequest::Hover { .. } => Ok(LspQueryResponse::Hover {
                    markdown: "fn demo() -> i32".into(),
                    state: "ready".into(),
                    content_modified: false,
                }),
                LspQueryRequest::GoToDefinition { path, line, character }
                | LspQueryRequest::FindReferences { path, line, character }
                | LspQueryRequest::GoToImplementation { path, line, character } => {
                    Ok(LspQueryResponse::Locations {
                        locations: vec![LocationItem {
                            path: path.to_string_lossy().into_owned(),
                            line: line as u64,
                            character: character as u64,
                            end_line: None,
                            end_character: None,
                        }],
                        state: "ready".into(),
                        truncated: false,
                        content_modified: false,
                    })
                }
                LspQueryRequest::Diagnostics { .. } => Ok(LspQueryResponse::Diagnostics {
                    items: vec![],
                    state: "ready".into(),
                    truncated: false,
                    content_modified: false,
                }),
                LspQueryRequest::DocumentSymbol { .. } => Ok(LspQueryResponse::Symbols {
                    symbols: vec![],
                    state: "ready".into(),
                    truncated: false,
                    content_modified: false,
                }),
                LspQueryRequest::WorkspaceSymbol { query, .. } => {
                    if query == "bad_input" {
                        return Err(Error::InvalidInput("bad query".into()));
                    }
                    if query == "not_ready" {
                        return Err(Error::Unavailable("indexing".into()));
                    }
                    Ok(LspQueryResponse::Symbols {
                        symbols: vec![litecode_lsp::SymbolItem {
                            name: query,
                            kind: "Function".into(),
                            line: 1,
                            character: 1,
                            end_line: None,
                            end_character: None,
                            path: Some("src/lib.rs".into()),
                        }],
                        state: "ready".into(),
                        truncated: false,
                        content_modified: false,
                    })
                }
            }
        })
    }
}

#[tokio::test]
async fn ipc_auth_rejects_wrong_token_and_accepts_valid() {
    let dir = tempfile::tempdir().unwrap();
    let handler = MockHandler::new();
    let server = LspIpcServer::bind(handler).await.unwrap();

    let err = LspIpcClient::connect(&server.addr_string(), "wrong-token", dir.path())
        .await
        .err()
        .expect("wrong token must fail");
    assert!(
        err.to_string().contains("invalid ipc token") || err.to_string().contains("closed"),
        "unexpected err: {err}"
    );

    let client = LspIpcClient::connect(&server.addr_string(), server.token(), dir.path())
        .await
        .expect("valid token must authenticate");
    assert!(client.is_alive());
}

#[tokio::test]
async fn ipc_concurrent_requests_multiplex_out_of_order() {
    let dir = tempfile::tempdir().unwrap();
    let handler = MockHandler::new();
    handler.set_delay("slow1", Duration::from_millis(250));
    handler.set_delay("slow2", Duration::from_millis(250));
    handler.set_delay("fast", Duration::from_millis(10));

    let server = LspIpcServer::bind(Arc::clone(&handler) as Arc<dyn LspWorkspaceHandler>)
        .await
        .unwrap();
    let client = Arc::new(
        LspIpcClient::connect(&server.addr_string(), server.token(), dir.path())
            .await
            .unwrap(),
    );

    let start = Instant::now();
    let cancel = CancellationToken::new();

    let c1 = Arc::clone(&client);
    let c2 = Arc::clone(&client);
    let c3 = Arc::clone(&client);
    let t1 = cancel.clone();
    let t2 = cancel.clone();
    let t3 = cancel.clone();

    let fast_elapsed = Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let fe = Arc::clone(&fast_elapsed);

    let futs = vec![
        tokio::spawn(async move {
            c1.query(
                LspQueryRequest::WorkspaceSymbol {
                    query: "slow1".into(),
                    path: None,
                },
                &t1,
            )
            .await
        }),
        tokio::spawn(async move {
            c2.query(
                LspQueryRequest::WorkspaceSymbol {
                    query: "slow2".into(),
                    path: None,
                },
                &t2,
            )
            .await
        }),
        tokio::spawn(async move {
            let res = c3
                .query(
                    LspQueryRequest::WorkspaceSymbol {
                        query: "fast".into(),
                        path: None,
                    },
                    &t3,
                )
                .await;
            *fe.lock().unwrap() = start.elapsed();
            res
        }),
    ];

    let results = join_all(futs).await;
    for r in results {
        let resp = r.unwrap().unwrap();
        assert!(matches!(resp, LspQueryResponse::Symbols { .. }));
    }

    assert!(
        handler.max_in_flight.load(Ordering::SeqCst) >= 2,
        "requests must execute concurrently on the server"
    );
    assert!(
        *fast_elapsed.lock().unwrap() < Duration::from_millis(180),
        "fast request must finish before slow requests (no HOL blocking), got {:?}",
        *fast_elapsed.lock().unwrap()
    );
}

#[tokio::test]
async fn ipc_cancel_aborts_single_request_and_keeps_connection_alive() {
    let dir = tempfile::tempdir().unwrap();
    let handler = MockHandler::new();
    handler.set_delay("hang", Duration::from_secs(10));

    let server = LspIpcServer::bind(Arc::clone(&handler) as Arc<dyn LspWorkspaceHandler>)
        .await
        .unwrap();
    let client = LspIpcClient::connect(&server.addr_string(), server.token(), dir.path())
        .await
        .unwrap();

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_trigger.cancel();
    });

    let started = Instant::now();
    let err = client
        .query(
            LspQueryRequest::WorkspaceSymbol {
                query: "hang".into(),
                path: None,
            },
            &cancel,
        )
        .await
        .expect_err("must cancel");
    assert!(matches!(err, Error::Cancelled(_)), "got {err:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel must return promptly"
    );

    // Give server a moment to observe $/cancelRequest.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        handler.observed_cancel.load(Ordering::SeqCst),
        "server must propagate $/cancelRequest to handler token"
    );

    // Connection stays alive for subsequent requests!
    let ok = client
        .query(
            LspQueryRequest::Hover {
                path: PathBuf::from("src/lib.rs"),
                line: 1,
                character: 1,
            },
            &CancellationToken::new(),
        )
        .await
        .expect("subsequent request after cancel must succeed");
    assert!(matches!(ok, LspQueryResponse::Hover { .. }));
}

#[tokio::test]
async fn ipc_error_variants_and_warm_error_only_write_feedback() {
    let dir = tempfile::tempdir().unwrap();
    let handler = MockHandler::new();
    let server = LspIpcServer::bind(Arc::clone(&handler) as Arc<dyn LspWorkspaceHandler>)
        .await
        .unwrap();
    let client = LspIpcClient::connect(&server.addr_string(), server.token(), dir.path())
        .await
        .unwrap();
    let cancel = CancellationToken::new();

    // Error kind preservation.
    let e_invalid = client
        .query(
            LspQueryRequest::WorkspaceSymbol {
                query: "bad_input".into(),
                path: None,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert!(matches!(e_invalid, Error::InvalidInput(_)));

    let e_unavail = client
        .query(
            LspQueryRequest::WorkspaceSymbol {
                query: "not_ready".into(),
                path: None,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert!(matches!(e_unavail, Error::Unavailable(_)));

    // Clean write => silence.
    handler.set_warm_error(None);
    let silent = client
        .post_write(Path::new("src/main.rs"), Some("fn main() {}"), &cancel)
        .await;
    assert!(silent.is_empty(), "clean write must be silent");

    // Warm Error => returns structured error diagnostic.
    handler.set_warm_error(Some("cannot find value `x`"));
    let diags = client
        .post_write(Path::new("src/main.rs"), Some("fn main() { x }"), &cancel)
        .await;
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].severity, "error");
    assert_eq!(diags[0].code.as_deref(), Some("E0425"));
    assert!(diags[0].message.contains("cannot find value `x`"));

    // After server shutdown, post_write degrades silently (Warm+Error-only invariant).
    server.shutdown();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let after_drop = client
        .post_write(Path::new("src/main.rs"), Some("fn main() { x }"), &cancel)
        .await;
    assert!(
        after_drop.is_empty(),
        "disconnected IPC post_write must stay silent"
    );
}

#[tokio::test]
async fn warm_error_only_silence_on_cold_hub_and_embedded_lazy() {
    let dir = tempfile::tempdir().unwrap();
    let rs_file = dir.path().join("main.rs");
    std::fs::write(&rs_file, "fn main() {}\n").unwrap();

    // Cold hub (is_warm = false) => silence.
    let hub = Arc::new(LspHub::new());
    hub.set_workspace(dir.path().to_path_buf());
    let cancel = CancellationToken::new();
    let diags = post_write_diagnostics_on_hub(&hub, false, &rs_file, Some("fn main() {}"), &cancel).await;
    assert!(diags.is_empty());

    // HubResolverHandler with cold hub over real IPC => silence on post_write, Unavailable on query.
    let hub_clone = Arc::clone(&hub);
    let resolver = Arc::new(HubResolverHandler::new(move |_| {
        Some((Arc::clone(&hub_clone), false))
    }));
    let server = LspIpcServer::bind(resolver).await.unwrap();
    let client = LspIpcClient::connect(&server.addr_string(), server.token(), dir.path())
        .await
        .unwrap();
    assert!(
        client
            .post_write(&rs_file, Some("fn main() {}"), &cancel)
            .await
            .is_empty()
    );
    let err = client
        .query(
            LspQueryRequest::Hover {
                path: rs_file.clone(),
                line: 1,
                character: 1,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unavailable(_)));

    // Standalone EmbeddedLsp: zero servers spawned at construction; post_write stays silent.
    let embedded = EmbeddedLsp::new(dir.path());
    assert!(!embedded.hub().is_active(), "lazy embedded must start cold");
    assert!(
        embedded
            .post_write(&rs_file, Some("fn main() {}"), &cancel)
            .await
            .is_empty()
    );
    assert!(
        !embedded.hub().is_active(),
        "post_write must not cold-spawn inactive hub"
    );
}

#[tokio::test]
async fn attach_or_embed_uses_discovery_file_and_falls_back_to_embedded() {
    let dir = tempfile::tempdir().unwrap();
    let handler = MockHandler::new();
    let server = LspIpcServer::bind(handler).await.unwrap();

    let disc_path = dir.path().join("engine-ipc.json");
    let mut workspaces = HashMap::new();
    workspaces.insert(dir.path().to_string_lossy().into_owned(), "ws-1".into());
    let record = DiscoveryRecord {
        pid: std::process::id(),
        addr: server.addr_string(),
        token: server.token().to_string(),
        workspaces,
    };
    record.write_atomic(&disc_path).unwrap();

    // Auto-discovery attaches to the live server.
    let attached = AttachOrEmbedLsp::connect_or_embed(
        dir.path().to_path_buf(),
        AttachConfig {
            ipc_addr: None,
            ipc_token: None,
            discovery_file: Some(disc_path),
        },
    )
    .await;
    assert!(attached.is_attached());
    let hover = attached
        .query(
            LspQueryRequest::Hover {
                path: PathBuf::from("src/lib.rs"),
                line: 1,
                character: 1,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(hover, LspQueryResponse::Hover { .. }));

    // Without IPC config or discovery file, falls back to standalone lazy EmbeddedLsp.
    let fallback =
        AttachOrEmbedLsp::connect_or_embed(dir.path().to_path_buf(), AttachConfig::default()).await;
    assert!(!fallback.is_attached());
}

#[test]
fn utf16_position_validation_and_index_readiness_gating() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.rs");
    // '😀' is 2 UTF-16 code units; "a😀b" has UTF-16 length 4 => valid 1-based char 1..=5.
    std::fs::write(&file, "a😀b\nsecond\n").unwrap();

    assert!(validate_position_on_file(&file, 1, 1).is_ok());
    assert!(validate_position_on_file(&file, 1, 5).is_ok());
    assert!(matches!(
        validate_position_on_file(&file, 1, 6),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        validate_position_on_file(&file, 0, 1),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        validate_position_on_file(&file, 3, 1),
        Err(Error::InvalidInput(_))
    ));

    // Empty result while Indexing or Degraded must fail as Unavailable (never false miss).
    let indexing_empty = LspToolOutput::new(String::new(), json!([]), false, IndexReadiness::Indexing);
    assert!(matches!(
        shape_locations(indexing_empty.clone(), &[]),
        Err(Error::Unavailable(_))
    ));
    assert!(matches!(
        shape_diagnostics(indexing_empty.clone(), "sample.rs"),
        Err(Error::Unavailable(_))
    ));
    assert!(matches!(
        shape_symbols(indexing_empty, false, &[]),
        Err(Error::Unavailable(_))
    ));

    let degraded_hover = LspToolOutput::new(String::new(), json!(null), false, IndexReadiness::Degraded)
        .with_degraded(Some("cargo metadata failed".into()));
    assert!(matches!(
        shape_hover(degraded_hover),
        Err(Error::Unavailable(_))
    ));

    // Ready + content_modified propagates cleanly.
    let modified_hover = LspToolOutput::new(
        String::new(),
        json!({ "contents": "fn foo()" }),
        true,
        IndexReadiness::Ready,
    );
    match shape_hover(modified_hover).unwrap() {
        LspQueryResponse::Hover {
            markdown,
            state,
            content_modified,
        } => {
            assert_eq!(markdown, "fn foo()");
            assert_eq!(state, "ok");
            assert!(content_modified);
        }
        other => panic!("unexpected {other:?}"),
    }
}
