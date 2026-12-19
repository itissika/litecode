use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use litecode_retrieval::ipc::{
    AttachConfig, BoxFuture, DiscoveryRecord, RetrievalClient, RetrievalIpcClient,
    RetrievalIpcServer, RetrievalWorkspaceHandler,
};
use litecode_retrieval::{CodeSearchHit, CodeSearchRequest, CodeSearchResponse, Error, Result};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct ScriptedHandler {
    fs_events: Mutex<Vec<(PathBuf, Vec<PathBuf>, bool)>>,
    slow_started: Notify,
    slow_cancelled: Notify,
}

impl ScriptedHandler {
    fn new() -> Self {
        Self {
            fs_events: Mutex::new(Vec::new()),
            slow_started: Notify::new(),
            slow_cancelled: Notify::new(),
        }
    }
}

impl RetrievalWorkspaceHandler for ScriptedHandler {
    fn search<'a>(
        &'a self,
        workspace_root: &'a Path,
        req: CodeSearchRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CodeSearchResponse>> {
        let root_str = workspace_root.display().to_string();
        let cancel = cancel.clone();
        Box::pin(async move {
            match req.query.as_str() {
                "" => Err(Error::InvalidInput("query must not be empty".into())),
                "unavailable" => Err(Error::Unavailable("engine warming".into())),
                "slow" => {
                    self.slow_started.notify_one();
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            self.slow_cancelled.notify_one();
                            Err(Error::Cancelled("server observed cancel".into()))
                        }
                        _ = tokio::time::sleep(Duration::from_secs(10)) => {
                            Ok(CodeSearchResponse { hits: vec![], sync_pct: Some(100), status: None })
                        }
                    }
                }
                "delayed" => {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Ok(CodeSearchResponse {
                        hits: vec![CodeSearchHit {
                            path: "src/delayed.rs".into(),
                            anchor_line: 10,
                            start_line: 8,
                            end_line: 14,
                            symbol: Some("fn delayed".into()),
                            via: "both".into(),
                            dense_similarity: 0.91,
                            text: "fn delayed() {}".into(),
                            snippet: "fn delayed() {}".into(),
                        }],
                        sync_pct: Some(100),
                        status: None,
                    })
                }
                other => Ok(CodeSearchResponse {
                    hits: vec![CodeSearchHit {
                        path: "src/fast.rs".into(),
                        anchor_line: 1,
                        start_line: 1,
                        end_line: 3,
                        symbol: Some(format!("root:{root_str}")),
                        via: "lex".into(),
                        dense_similarity: 0.0,
                        text: format!("query={other}"),
                        snippet: format!("query={other}"),
                    }],
                    sync_pct: Some(95),
                    status: None,
                }),
            }
        })
    }

    fn notify_fs_changes<'a>(
        &'a self,
        workspace_root: &'a Path,
        paths: Vec<PathBuf>,
        deleted: bool,
    ) -> BoxFuture<'a, ()> {
        let root = workspace_root.to_path_buf();
        Box::pin(async move {
            self.fs_events
                .lock()
                .unwrap()
                .push((root, paths, deleted));
        })
    }
}

#[tokio::test]
async fn ipc_auth_rejects_wrong_token_and_accepts_valid() {
    let dir = tempfile::tempdir().unwrap();
    let handler = Arc::new(ScriptedHandler::new());
    let server = RetrievalIpcServer::bind(handler).await.unwrap();
    let addr = server.addr().to_string();

    let bad = RetrievalIpcClient::connect(&addr, "wrong-token", dir.path()).await;
    assert!(bad.is_err(), "wrong token must be rejected");

    let good = RetrievalIpcClient::connect(&addr, server.token(), dir.path())
        .await
        .expect("valid token must authenticate");
    assert!(good.is_connected());

    let cancel = CancellationToken::new();
    let resp = good
        .search(
            CodeSearchRequest {
                query: "hello".into(),
                include_pattern: None,
                top_k: 5,
                min_score: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp.hits.len(), 1);
    assert_eq!(resp.hits[0].text, "query=hello");
    assert_eq!(resp.sync_pct, Some(95));
    server.shutdown();
}

#[tokio::test]
async fn ipc_concurrent_searches_multiplex_out_of_order() {
    let dir = tempfile::tempdir().unwrap();
    let handler = Arc::new(ScriptedHandler::new());
    let server = RetrievalIpcServer::bind(handler).await.unwrap();
    let client = Arc::new(
        RetrievalIpcClient::connect(&server.addr().to_string(), server.token(), dir.path())
            .await
            .unwrap(),
    );

    let cancel = CancellationToken::new();
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let c1 = Arc::clone(&client);
    let o1 = Arc::clone(&order);
    let t1 = cancel.clone();
    let slow_fut = async move {
        let res = c1
            .search(
                CodeSearchRequest {
                    query: "delayed".into(),
                    include_pattern: None,
                    top_k: 5,
                    min_score: None,
                },
                &t1,
            )
            .await
            .unwrap();
        o1.lock().unwrap().push("delayed");
        res
    };

    let c2 = Arc::clone(&client);
    let o2 = Arc::clone(&order);
    let t2 = cancel.clone();
    let fast_fut = async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        let res = c2
            .search(
                CodeSearchRequest {
                    query: "fast".into(),
                    include_pattern: None,
                    top_k: 5,
                    min_score: None,
                },
                &t2,
            )
            .await
            .unwrap();
        o2.lock().unwrap().push("fast");
        res
    };

    let (slow_res, fast_res) = tokio::join!(slow_fut, fast_fut);
    assert_eq!(slow_res.hits[0].path, "src/delayed.rs");
    assert_eq!(fast_res.hits[0].path, "src/fast.rs");
    assert_eq!(*order.lock().unwrap(), vec!["fast", "delayed"]);
    server.shutdown();
}

#[tokio::test]
async fn ipc_cancel_aborts_single_request_and_keeps_connection_alive() {
    let dir = tempfile::tempdir().unwrap();
    let handler = Arc::new(ScriptedHandler::new());
    let server = RetrievalIpcServer::bind(handler.clone()).await.unwrap();
    let client = Arc::new(
        RetrievalIpcClient::connect(&server.addr().to_string(), server.token(), dir.path())
            .await
            .unwrap(),
    );

    let cancel_slow = CancellationToken::new();
    let c_slow = Arc::clone(&client);
    let token_clone = cancel_slow.clone();
    let task = tokio::spawn(async move {
        c_slow
            .search(
                CodeSearchRequest {
                    query: "slow".into(),
                    include_pattern: None,
                    top_k: 5,
                    min_score: None,
                },
                &token_clone,
            )
            .await
    });

    tokio::time::timeout(Duration::from_secs(2), handler.slow_started.notified())
        .await
        .expect("slow request should reach handler");
    cancel_slow.cancel();

    let err = task.await.unwrap().expect_err("slow search must cancel");
    assert!(matches!(err, Error::Cancelled(_)), "got {err:?}");

    tokio::time::timeout(Duration::from_secs(2), handler.slow_cancelled.notified())
        .await
        .expect("server must observe $/cancelRequest");

    // Connection must stay alive for subsequent calls.
    assert!(client.is_connected());
    let ok = client
        .search(
            CodeSearchRequest {
                query: "still-alive".into(),
                include_pattern: None,
                top_k: 4,
                min_score: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ok.hits[0].text, "query=still-alive");
    server.shutdown();
}

#[tokio::test]
async fn ipc_notify_fs_changes_and_error_variant_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let handler = Arc::new(ScriptedHandler::new());
    let server = RetrievalIpcServer::bind(handler.clone()).await.unwrap();
    let client = RetrievalClient::attach(&server.addr().to_string(), server.token(), dir.path())
        .await
        .unwrap();
    assert!(client.is_enabled());

    let cancel = CancellationToken::new();
    let invalid = client
        .search(
            CodeSearchRequest {
                query: String::new(),
                include_pattern: None,
                top_k: 5,
                min_score: None,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert!(matches!(invalid, Error::InvalidInput(_)), "{invalid:?}");

    let unavail = client
        .search(
            CodeSearchRequest {
                query: "unavailable".into(),
                include_pattern: None,
                top_k: 5,
                min_score: None,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert!(matches!(unavail, Error::Unavailable(_)), "{unavail:?}");

    let changed = vec![dir.path().join("src/lib.rs")];
    client.notify_files_changed(&changed, false).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if !handler.fs_events.lock().unwrap().is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "notify_fs_changes should arrive at handler"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let events = handler.fs_events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1, changed);
    assert!(!events[0].2);
    server.shutdown();
}

#[tokio::test]
async fn attach_or_noop_uses_discovery_file_and_falls_back_to_noop() {
    let dir = tempfile::tempdir().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    let state_dir = tempfile::tempdir().unwrap();
    let discovery_path = state_dir.path().join("engine-ipc.json");

    let handler = Arc::new(ScriptedHandler::new());
    let server = RetrievalIpcServer::bind(handler).await.unwrap();

    let mut workspaces = HashMap::new();
    workspaces.insert(
        litecode_retrieval::lap::canon_abs_lossy(dir.path())
            .to_string_lossy()
            .into_owned(),
        "ws-1".into(),
    );
    let record = DiscoveryRecord {
        pid: std::process::id(),
        addr: server.addr().to_string(),
        token: server.token().to_string(),
        workspaces,
    };
    record.write_atomic(&discovery_path).unwrap();

    // Matching workspace auto-attaches.
    let attached = RetrievalClient::connect_or_noop(
        dir.path(),
        AttachConfig {
            addr: None,
            token: None,
            discovery_path: Some(discovery_path.clone()),
        },
    )
    .await;
    assert!(attached.is_enabled());
    let resp = attached
        .search(
            CodeSearchRequest {
                query: "auto".into(),
                include_pattern: None,
                top_k: 3,
                min_score: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp.hits[0].text, "query=auto");

    // Non-matching workspace falls back to Noop (is_enabled() == false).
    let noop = RetrievalClient::connect_or_noop(
        other_dir.path(),
        AttachConfig {
            addr: None,
            token: None,
            discovery_path: Some(discovery_path),
        },
    )
    .await;
    assert!(!noop.is_enabled());
    let err = noop
        .search(
            CodeSearchRequest {
                query: "auto".into(),
                include_pattern: None,
                top_k: 3,
                min_score: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unavailable(_)));
    server.shutdown();
}

#[cfg(feature = "lexical")]
#[test]
fn lexical_search_and_ast_shaping_work_without_semantic_deps() {
    use litecode_retrieval::code_search::{LexicalPrimitive, LexicalQuery};
    use litecode_retrieval::shaping::shape_search_hits;

    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(
        src_dir.join("auth.rs"),
        "pub struct AuthService;\nimpl AuthService {\n    pub fn verify_token(tok: &str) -> bool {\n        !tok.is_empty()\n    }\n}\n",
    )
    .unwrap();

    let matches = LexicalPrimitive::search(&LexicalQuery {
        pattern: "verify_token".into(),
        root: dir.path().to_path_buf(),
        path: None,
        case_sensitive: true,
        whole_word: false,
        is_regex: false,
        include: None,
        exclude: None,
        multiline: false,
        max_matches: 10,
        before_context: 0,
        after_context: 0,
        min_line: 0,
    })
    .unwrap();
    assert_eq!(matches.len(), 1);
    let raw_hits: Vec<_> = matches.iter().map(|m| m.to_hit(1.0)).collect();
    let shaped = shape_search_hits(Some(dir.path()), "verify_token", &raw_hits);
    assert_eq!(shaped.len(), 1);
    assert_eq!(shaped[0].via, "lex");
    assert!(
        shaped[0]
            .symbol
            .as_deref()
            .unwrap_or_default()
            .contains("verify_token"),
        "{:?}",
        shaped[0]
    );
}

#[cfg(feature = "semantic")]
#[tokio::test]
async fn semantic_runtime_indexes_and_serves_over_retrieval_ipc() {
    use litecode_retrieval::code_search::{
        CodeSearchRuntime, HashEmbedder, SemanticEngine, index_workspace_blocking,
    };
    use litecode_retrieval::shaping::shape_search_hits;

    struct InProcessSemanticHandler {
        runtime: Arc<CodeSearchRuntime>,
    }

    impl RetrievalWorkspaceHandler for InProcessSemanticHandler {
        fn search<'a>(
            &'a self,
            workspace_root: &'a Path,
            req: CodeSearchRequest,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<CodeSearchResponse>> {
            let rt = Arc::clone(&self.runtime);
            let root = workspace_root.to_path_buf();
            Box::pin(async move {
                let raw = SemanticEngine::search(
                    &rt,
                    &req.query,
                    req.include_pattern.as_deref(),
                    req.top_k,
                )?;
                let hits = shape_search_hits(Some(&root), &req.query, &raw);
                Ok(CodeSearchResponse {
                    hits,
                    sync_pct: Some(100),
                    status: None,
                })
            })
        }

        fn notify_fs_changes<'a>(
            &'a self,
            _workspace_root: &'a Path,
            _paths: Vec<PathBuf>,
            _deleted: bool,
        ) -> BoxFuture<'a, ()> {
            Box::pin(std::future::ready(()))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(
        src_dir.join("billing.rs"),
        "pub fn calculate_invoice_total(cents: u64, tax_bps: u64) -> u64 {\n    cents + (cents * tax_bps) / 10_000\n}\n",
    )
    .unwrap();

    let index = index_workspace_blocking(dir.path(), Box::new(HashEmbedder)).unwrap();
    let runtime = Arc::new(CodeSearchRuntime::new(
        dir.path().to_path_buf(),
        index,
        Some(Box::new(HashEmbedder)),
    ));

    let server = RetrievalIpcServer::bind(Arc::new(InProcessSemanticHandler { runtime }))
        .await
        .unwrap();
    let client = RetrievalClient::attach(&server.addr().to_string(), server.token(), dir.path())
        .await
        .unwrap();

    let resp = client
        .search(
            CodeSearchRequest {
                query: "calculate_invoice_total".into(),
                include_pattern: None,
                top_k: 5,
                min_score: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!resp.hits.is_empty());
    assert_eq!(resp.hits[0].path, "src/billing.rs");
    assert!(
        resp.hits[0]
            .symbol
            .as_deref()
            .unwrap_or_default()
            .contains("calculate_invoice_total"),
        "{:?}",
        resp.hits[0]
    );
    server.shutdown();
}
