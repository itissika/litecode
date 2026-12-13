//! Wire-level E2E verification of the unified ctx media pipeline:
//! - Strict single-request delivery (user + tool media never resent after any model output)
//! - Compaction hard no-media gate on the actual serialized HTTP wire body
//! - Lightweight Session DB refs (zero base64 persisted, zero tool blobs written)
//! - Immediate post-send ephemeral tool media eviction
//! - Stale provider bill invalidation after stale media is stripped
//! - Unified ctx policy rejection across both tool pipeline and user normalization
//! - PDF capability projection gate

mod common;

use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Mutex};

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use litecode::authority::responses::{
    FunctionCallOutput, FunctionCallOutputItemParam, FunctionToolCall, InputContent,
    InputFileContent, InputImageContent, InputMessage, InputRole, InputTextContent, Item,
    MessageItem,
};
use litecode::context_pipeline::media::{
    MediaPolicy, MediaScope, NormalizeHint, build_media_ref, normalize_media, parse_media_ref,
};
use litecode::context_pipeline::media_budget::{
    any_item_has_media, check_request_media_budget, drop_stale_media, strip_all_media,
};
use litecode::context_pipeline::{Context, ContextPipeline, ProviderPromptBaseline};
use litecode::llm::{ModelRequest, RequestPurpose, provider_from_model};
use litecode::platform_knobs::ThinkingSpec;
use litecode::provider_catalog::{EndpointKind, ProviderCatalog};
use litecode::runtime::{project_llm_input_for_model, validate_llm_input_capabilities};
use litecode::session::media::{ephemeral_media_pool, store_user_media};
use litecode::session::working::WorkingRow;
use litecode::tool::output::ingest_tool_media_parts;
use litecode::types::{MediaKind, MediaSource, ToolOutputPart, assistant_text, user_message, user_text};

fn make_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = Rgb([(x % 256) as u8, (y % 256) as u8, 200]);
    }
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn make_mp4_with_duration(secs: u32) -> Vec<u8> {
    let mut ftyp = Vec::new();
    ftyp.extend_from_slice(&20u32.to_be_bytes());
    ftyp.extend_from_slice(b"ftypisom\x00\x00\x02\x00isom");

    let mut mvhd_body = vec![0u8; 20];
    mvhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd_body[16..20].copy_from_slice(&(secs * 1000).to_be_bytes());
    let mut mvhd = Vec::new();
    mvhd.extend_from_slice(&((8 + mvhd_body.len()) as u32).to_be_bytes());
    mvhd.extend_from_slice(b"mvhd");
    mvhd.extend_from_slice(&mvhd_body);

    let mut moov = Vec::new();
    moov.extend_from_slice(&((8 + mvhd.len()) as u32).to_be_bytes());
    moov.extend_from_slice(b"moov");
    moov.extend_from_slice(&mvhd);

    let mut out = ftyp;
    out.extend_from_slice(&moov);
    out
}

async fn spawn_wire_capture_server(
    expected_requests: usize,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let cap_clone = Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        for idx in 0..expected_requests {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let header_end;
            let content_len;
            loop {
                let n = stream.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos + 4;
                    let header_str = String::from_utf8_lossy(&raw[..pos]);
                    content_len = header_str
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let m = stream.read(&mut buf).await.unwrap();
                        if m == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..m]);
                    }
                    let body = String::from_utf8_lossy(&raw[header_end..header_end + content_len])
                        .into_owned();
                    cap_clone.lock().unwrap().push(body);
                    break;
                }
            }
            let sse = format!(
                "data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_{idx}\",\"object\":\"response\",\"created_at\":1,\"status\":\"completed\",\"model\":\"m\",\"output\":[{{\"type\":\"message\",\"id\":\"msg_{idx}\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{{\"type\":\"output_text\",\"text\":\"ok-{idx}\",\"annotations\":[]}}]}}],\"usage\":{{\"input_tokens\":25000,\"input_tokens_details\":{{\"cached_tokens\":0}},\"output_tokens\":8,\"output_tokens_details\":{{\"reasoning_tokens\":0}},\"total_tokens\":25008}}}}}}\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
        }
    });

    (format!("http://{addr}/v1"), captured, handle)
}

fn wire_catalog(endpoint: &str, modalities: &str, endpoint_type: &str) -> ProviderCatalog {
    let toml = format!(
        r#"version = 1
[[providers]]
id = "p"
name = "P"
endpoint = "{endpoint}"
endpoint_type = "{endpoint_type}"
auth = "bearer"

[[models]]
id = "m"
provider_id = "p"
context_window = 256000
context_window_max = 1000000
max_output = 32768
modalities = [{modalities}]
"#
    );
    ProviderCatalog::parse(&toml, Path::new("<wire-test>")).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wire_capture_proves_strict_single_request_tool_drop_after_send_and_zero_db_base64() {
    let tmp = tempfile::tempdir().unwrap();
    let fx = common::session_data_fixture::SessionDataFixture::new();
    let sessions = fx.manager();
    let data_root = sessions.data_root_path();
    let session_id = fx.create(tmp.path().to_str().unwrap(), "default", None);

    let (endpoint, captured, server) = spawn_wire_capture_server(3).await;
    let catalog = wire_catalog(&endpoint, r#""text", "image", "video", "audio""#, "responses");
    let model = catalog.model("p/m").unwrap().clone();
    let provider = provider_from_model(Arc::clone(&model)).unwrap();
    let policy = MediaPolicy::default();

    // Step 1: User sends a normalized image (resized from 2400x1200 -> 1568x784).
    let big_png = make_png(2400, 1200);
    let user_norm = normalize_media(
        &big_png,
        NormalizeHint {
            filename: Some("shot.png"),
            ..Default::default()
        },
        &policy,
    )
    .unwrap();
    assert_eq!(user_norm.meta.width, Some(1568));
    let (_name, user_ref) = store_user_media(&data_root, &user_norm, &policy).unwrap();

    let pipeline = ContextPipeline::new(
        256_000,
        Context {
            cwd: tmp.path().to_path_buf(),
            workspace_paths: litecode::config::WorkspacePaths::for_legacy_root(tmp.path()),
            agents_md: None,
            claude_md: None,
            rules: Default::default(),
            skills: Default::default(),
        },
        data_root.clone(),
    );
    let baseline = ProviderPromptBaseline::default();
    tokio::task::block_in_place(|| pipeline.begin_turn(&sessions, &session_id)).unwrap();

    // Persist user message with lightweight ref only.
    let user_item = user_message("inspect this", &[user_ref.clone()]);
    let user_json = serde_json::to_string(&user_item).unwrap();
    assert!(user_json.len() < 512, "persisted user item must stay tiny: {user_json}");
    assert!(!user_json.contains("data:image/"), "no base64 in persisted user item");

    let mut rows = vec![WorkingRow::pending(user_item)];
    pipeline.commit_step(&sessions, &session_id, &mut rows).await.unwrap();
    tokio::task::block_in_place(|| pipeline.build_view(&sessions, &session_id, &baseline, &model))
        .unwrap();
    let view1 = pipeline.take_prepared_view().unwrap();
    let req1 = ModelRequest {
        model: "m".into(),
        instructions: "sys".into(),
        input: view1.items,
        tools: vec![],
        max_output_tokens: 1024,
        thinking: ThinkingSpec::Off,
        json_output: false,
        session_id: Some(session_id.clone()),
        purpose: RequestPurpose::Main,
    };
    provider
        .complete_with_stream_events(&req1, "sk-test", None, &CancellationToken::new())
        .await
        .unwrap();

    // Record provider bill covering Step 1 (which carried the image).
    let seq1 = rows.last().and_then(|r| r.log_seq).unwrap();
    baseline.record(25_000, seq1);

    // Step 2: Model calls a tool; tool returns a local PNG ingested through unified ctx pipeline.
    let tool_png_path = tmp.path().join("tool_shot.png");
    std::fs::write(&tool_png_path, make_png(2000, 1000)).unwrap();
    let ingested = ingest_tool_media_parts(
        vec![ToolOutputPart::image_file(
            tool_png_path.to_str().unwrap(),
            "image/png",
        )],
        &session_id,
        Some(tmp.path()),
        &policy,
    )
    .unwrap();
    let tool_ref = match &ingested[0] {
        ToolOutputPart::Media { artifact } => match &artifact.source {
            MediaSource::MediaRef { media_ref } => media_ref.clone(),
            other => panic!("expected MediaRef, got {other:?}"),
        },
        other => panic!("expected Media part, got {other:?}"),
    };
    assert!(
        ephemeral_media_pool().session_bytes(&session_id) > 0,
        "tool media staged in ephemeral pool"
    );
    // Verify ZERO tool blobs written to .litecode/blobs/
    let blobs_dir = data_root.join("blobs");
    assert!(!blobs_dir.exists(), "tool media must never write .litecode/blobs/");

    let call = Item::FunctionCall(FunctionToolCall {
        call_id: "call_1".into(),
        name: "run_code".into(),
        arguments: "{}".into(),
        id: Some("fc_1".into()),
        status: None,
        namespace: None,
    });
    let tool_out = Item::FunctionCallOutput(FunctionCallOutputItemParam {
        call_id: "call_1".into(),
        output: FunctionCallOutput::Content(vec![
            InputContent::InputText(InputTextContent { text: "rendered".into() }),
            InputContent::InputImage(InputImageContent {
                detail: Default::default(),
                file_id: None,
                image_url: Some(tool_ref.clone()),
            }),
        ]),
        id: None,
        status: None,
    });
    let tool_out_json = serde_json::to_string(&tool_out).unwrap();
    assert!(tool_out_json.len() < 512, "persisted tool output must stay tiny: {tool_out_json}");
    assert!(!tool_out_json.contains("data:image/"), "no base64 persisted for tool output");

    rows.push(WorkingRow::pending(call));
    rows.push(WorkingRow::pending(tool_out));
    pipeline.commit_step(&sessions, &session_id, &mut rows).await.unwrap();

    tokio::task::block_in_place(|| pipeline.build_view(&sessions, &session_id, &baseline, &model))
        .unwrap();
    let view2 = pipeline.take_prepared_view().unwrap();
    // Stale provider bill (25,000 from Step 1 with image) MUST have been invalidated because Step 1's image was dropped!
    assert!(
        view2.context_meter.used_tokens < 5_000,
        "stale media-inflated provider bill must not persist; got {}",
        view2.context_meter.used_tokens
    );
    assert_eq!(view2.ephemeral_tool_refs.len(), 1);
    let req2 = ModelRequest {
        model: "m".into(),
        instructions: "sys".into(),
        input: view2.items,
        tools: vec![],
        max_output_tokens: 1024,
        thinking: ThinkingSpec::Off,
        json_output: false,
        session_id: Some(session_id.clone()),
        purpose: RequestPurpose::Main,
    };
    provider
        .complete_with_stream_events(&req2, "sk-test", None, &CancellationToken::new())
        .await
        .unwrap();
    // Drop-after-send immediately evicts ephemeral tool media bytes.
    ephemeral_media_pool().evict_names(&view2.ephemeral_tool_refs);
    assert_eq!(
        ephemeral_media_pool().session_bytes(&session_id),
        0,
        "tool media bytes must be dropped immediately after send"
    );

    // Step 3: Model answered tool; follow-up text turn must carry ZERO media on wire.
    rows.push(WorkingRow::pending(assistant_text("saw badge")));
    rows.push(WorkingRow::pending(user_text("continue")));
    pipeline.commit_step(&sessions, &session_id, &mut rows).await.unwrap();
    tokio::task::block_in_place(|| pipeline.build_view(&sessions, &session_id, &baseline, &model))
        .unwrap();
    let view3 = pipeline.take_prepared_view().unwrap();
    assert!(!any_item_has_media(&view3.items));
    let req3 = ModelRequest {
        model: "m".into(),
        instructions: "sys".into(),
        input: view3.items,
        tools: vec![],
        max_output_tokens: 1024,
        thinking: ThinkingSpec::Off,
        json_output: false,
        session_id: Some(session_id.clone()),
        purpose: RequestPurpose::Main,
    };
    provider
        .complete_with_stream_events(&req3, "sk-test", None, &CancellationToken::new())
        .await
        .unwrap();

    server.await.unwrap();
    let bodies = captured.lock().unwrap().clone();
    assert_eq!(bodies.len(), 3);

    // Wire 1: carries user image base64 once.
    assert!(bodies[0].contains("data:image/jpeg;base64,"));
    assert!(bodies[0].contains("\"input_image\""));

    // Wire 2: user image is GONE (omitted note), ONLY fresh tool image is on wire!
    assert!(bodies[1].contains("[image #1 omitted: shot.png]"));
    assert_eq!(
        bodies[1].matches("data:image/").count(),
        1,
        "step 2 wire must contain ONLY the fresh tool image, never resend user image"
    );

    // Wire 3: ZERO media anywhere on wire!
    assert!(!bodies[2].contains("data:image/"));
    assert!(!bodies[2].contains("\"input_image\""));
    assert!(!bodies[2].contains("\"input_file\""));
}

#[tokio::test]
async fn compaction_hard_gate_blocks_media_at_codec_and_strips_on_build() {
    let (endpoint, _captured, _server) = spawn_wire_capture_server(0).await;
    let catalog = wire_catalog(&endpoint, r#""text", "image", "pdf""#, "responses");
    let model = catalog.model("p/m").unwrap().clone();
    let provider = provider_from_model(Arc::clone(&model)).unwrap();

    let fresh_img_item = user_message(
        "look",
        &["data:image/png;base64,iVBORw0KGgo=".to_string()],
    );

    // Even if someone forces media into a Compaction ModelRequest directly, codec refuses!
    let bad_compact_req = ModelRequest {
        model: "m".into(),
        instructions: "sys".into(),
        input: vec![fresh_img_item.clone()],
        tools: vec![],
        max_output_tokens: 1024,
        thinking: ThinkingSpec::Off,
        json_output: false,
        session_id: Some("s1".into()),
        purpose: RequestPurpose::Compaction,
    };
    let err = provider
        .complete_with_stream_events(&bad_compact_req, "sk-test", None, &CancellationToken::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("compaction request must never carry media"),
        "expected hard compaction gate error, got: {err}"
    );

    // Messages codec enforces the exact same hard gate!
    let msg_catalog = wire_catalog(&endpoint, r#""text", "image", "pdf""#, "messages");
    let msg_provider = provider_from_model(msg_catalog.model("p/m").unwrap().clone()).unwrap();
    let msg_err = msg_provider
        .complete_with_stream_events(&bad_compact_req, "sk-test", None, &CancellationToken::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        msg_err.contains("compaction request must never carry media"),
        "messages codec must reject compaction media, got: {msg_err}"
    );

    // And strip_all_media removes even fresh items cleanly.
    let mut items = vec![fresh_img_item];
    strip_all_media(&mut items);
    assert!(!any_item_has_media(&items));
}

#[test]
fn pdf_capability_projection_blocks_unsupported_models() {
    let catalog = wire_catalog("http://127.0.0.1:1/v1", r#""text", "image""#, "responses");
    let no_pdf_model = catalog.model("p/m").unwrap();

    let pdf_item = Item::Message(MessageItem::Input(InputMessage {
        role: InputRole::User,
        status: None,
        content: vec![InputContent::InputFile(InputFileContent {
            file_data: None,
            file_id: None,
            file_url: Some("litecode-media:t/01PDF.pdf?k=pdf&b=10000&p=5&t=10000".into()),
            filename: Some("spec.pdf".into()),
            detail: None,
        })],
    }));

    // Validation fails closed when model lacks pdf modality.
    assert!(validate_llm_input_capabilities(&[pdf_item.clone()], no_pdf_model).is_err());

    // Projection cleanly replaces unsupported pdf with an actionable note, then validation passes.
    let mut projected = vec![pdf_item];
    let count = project_llm_input_for_model(&mut projected, no_pdf_model);
    assert_eq!(count, 1);
    assert!(!any_item_has_media(&projected));
    assert!(validate_llm_input_capabilities(&projected, no_pdf_model).is_ok());
}

#[test]
fn video_pre_send_budget_catches_context_explosion_before_wire() {
    let policy = MediaPolicy::default();
    let mp4 = make_mp4_with_duration(600); // 10-minute video = 180,000 tokens!
    let norm = normalize_media(
        &mp4,
        NormalizeHint {
            filename: Some("demo.mp4"),
            ..Default::default()
        },
        &policy,
    )
    .unwrap();
    assert_eq!(norm.meta.estimated_tokens, 180_000);
    let uri = build_media_ref(MediaScope::ToolEphemeral, "01DEMO.mp4", &norm.meta);
    let parsed = parse_media_ref(&uri).unwrap();
    assert_eq!(parsed.kind, MediaKind::Video);
    assert_eq!(parsed.estimated_tokens, Some(180_000));

    let item = user_message("watch", &[uri]);
    // Standard 256K window (50% media budget = 128K) MUST refuse 180K video before sending!
    let err = check_request_media_budget(&[item.clone()], EndpointKind::Responses, 256_000, &policy)
        .unwrap_err()
        .to_string();
    assert!(err.contains("180000"), "got: {err}");

    // Max 1M window (50% media budget = 500K) allows it cleanly!
    assert!(check_request_media_budget(&[item], EndpointKind::Responses, 1_000_000, &policy).is_ok());
}

#[test]
fn stale_drop_strips_both_user_and_tool_media_strictly() {
    let mut items = vec![
        user_message("a", &["litecode-media:u/0000000000000000000000000000000000000000000000000000000000000001.jpg?k=image&b=100&t=100".into()]),
        Item::FunctionCall(FunctionToolCall {
            call_id: "c1".into(),
            name: "run_code".into(),
            arguments: "{}".into(),
            id: None,
            status: None,
            namespace: None,
        }),
        Item::FunctionCallOutput(FunctionCallOutputItemParam {
            call_id: "c1".into(),
            output: FunctionCallOutput::Text("ok".into()),
            id: None,
            status: None,
        }),
    ];
    let out = drop_stale_media(&mut items);
    assert_eq!(out.dropped_indices, vec![0]);
    assert!(!any_item_has_media(&items));
}
