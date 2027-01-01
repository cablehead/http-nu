use std::sync::Arc;
use std::time::Instant;

use arc_swap::ArcSwap;
use http_body_util::{BodyExt, Empty, Full};
use hyper::{body::Bytes, Request};
use tokio::time::Duration;

use crate::commands::{
    BusPubCommand, BusSubCommand, MjCommand, PrintCommand, StaticCommand, StaticHrefCommand, ToSse,
};
use crate::handler::{handle, AppConfig};

fn default_config() -> Arc<AppConfig> {
    Arc::new(AppConfig {
        trusted_proxies: vec![],
        datastar: false,
        datastar_rocket: false,
        dev: false,
    })
}

#[tokio::test]
async fn test_handle() {
    let engine = test_engine(r#"{|req| "hello world" }"#);

    let req = Request::builder()
        .method("GET")
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(
        Arc::new(ArcSwap::from_pointee(engine)),
        None,
        default_config(),
        req,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);

    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("hello world"));
}

#[tokio::test]
async fn test_handle_with_response_start() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
        match $req {
            {uri: "/resource" method: "POST"} => {
                "created resource" | metadata set { merge {'http.response': {
                    status: 201
                    headers: {
                        "Content-Type": "text/plain"
                        "X-Custom": "test"
                    }
                }}}
            }
        }
    }"#,
    )));

    // Test successful POST to /resource
    let req = Request::builder()
        .method("POST")
        .uri("/resource")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine.clone(), None, default_config(), req)
        .await
        .unwrap();

    // Verify response metadata
    assert_eq!(resp.status(), 201);
    assert_eq!(resp.headers()["content-type"], "text/plain");
    assert_eq!(resp.headers()["x-custom"], "test");

    // Verify body
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        String::from_utf8(body.to_vec()).unwrap(),
        "created resource"
    );
}

#[tokio::test]
async fn test_handle_post() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(r#"{|req| $in }"#)));

    // Create POST request with a body
    let body = "Hello from the request body!";
    let req = Request::builder()
        .method("POST")
        .uri("/echo")
        .body(Full::new(Bytes::from(body)))
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();

    // Verify response status
    assert_eq!(resp.status(), 200);

    // Verify body is echoed back
    let resp_body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(String::from_utf8(resp_body.to_vec()).unwrap(), body);
}

#[tokio::test]
async fn test_handle_streaming() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            1..3 | each { |n| sleep 0.1sec; $n }
        }"#,
    )));

    let req = Request::builder()
        .method("GET")
        .uri("/stream")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 200);

    let mut body = resp.into_body();
    let start_time = Instant::now();
    let mut collected = Vec::new();

    loop {
        match body.frame().await {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    let chunk_str = String::from_utf8(data.to_vec()).unwrap();
                    let elapsed = start_time.elapsed();
                    collected.push((chunk_str.trim().to_string(), elapsed));
                }
            }
            Some(Err(e)) => panic!("Error reading frame: {e}"),
            None => break,
        }
    }

    // Should have 3 chunks
    assert_eq!(collected.len(), 3);
    assert_timing_sequence(&collected);
}

/// When the SSE cancel token fires (e.g. on `--watch` reload), the response
/// body must terminate with a stream error -- not a clean end-of-stream.
/// Browsers / datastar's `@get` only auto-retry on connection errors;
/// a clean close is treated as a successful "finished" and the page goes silent.
#[tokio::test]
async fn test_sse_cancel_signals_error_to_client() {
    let engine = test_engine(
        r#"{|req|
            1.. | each {|n| sleep 50ms; {data: $"tick=($n)"} } | to sse
        }"#,
    );
    let cancel = engine.sse_cancel_token.clone();

    let req = Request::builder()
        .method("GET")
        .uri("/sse")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(
        Arc::new(ArcSwap::from_pointee(engine)),
        None,
        default_config(),
        req,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");

    let mut body = resp.into_body();

    // Drain a couple of data frames so we know the stream is actually live.
    for _ in 0..2 {
        match body.frame().await {
            Some(Ok(frame)) if frame.is_data() => {}
            other => panic!("expected SSE data frame, got: {other:?}"),
        }
    }

    // Simulate a `--watch` reload by cancelling the SSE token.
    cancel.cancel();

    // After cancellation the stream must yield an error, not a clean end.
    // We tolerate any in-flight data already in the channel before the error
    // arrives.
    loop {
        match body.frame().await {
            Some(Ok(_)) => continue, // drain any inflight items
            Some(Err(_)) => return,  // expected: error -> client retries
            None => panic!(
                "SSE stream ended cleanly on cancel; \
                 client treats this as a successful 'finished' and will not retry"
            ),
        }
    }
}

/// Same contract for brotli-encoded SSE: cancellation must surface as a
/// stream error, not a clean end. BrotliStream propagates the inner Err
/// through (skipping FINISH); the client sees a truncated/decoder-error
/// body and retries.
#[tokio::test]
async fn test_sse_brotli_cancel_signals_error_to_client() {
    let engine = test_engine(
        r#"{|req|
            1.. | each {|n| sleep 50ms; {data: $"tick=($n)"} } | to sse
        }"#,
    );
    let cancel = engine.sse_cancel_token.clone();

    let req = Request::builder()
        .method("GET")
        .uri("/sse")
        .header("Accept-Encoding", "br")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(
        Arc::new(ArcSwap::from_pointee(engine)),
        None,
        default_config(),
        req,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    assert_eq!(resp.headers()["content-encoding"], "br");

    let mut body = resp.into_body();

    // Drain a couple of (compressed) data frames to confirm the stream is live.
    for _ in 0..2 {
        match body.frame().await {
            Some(Ok(frame)) if frame.is_data() => {}
            other => panic!("expected brotli SSE data frame, got: {other:?}"),
        }
    }

    cancel.cancel();

    loop {
        match body.frame().await {
            Some(Ok(_)) => continue,
            Some(Err(_)) => return,
            None => panic!(
                "brotli SSE stream ended cleanly on cancel; \
                 client treats this as success and will not retry"
            ),
        }
    }
}

/// `.bus sub` blocks in a signal-aware `recv_timeout` loop with nothing
/// published to it -- genuinely idle, the same shape as an idle `.cat
/// --follow`. Used instead of a timer-driven generator (`1.. | each { sleep
/// ...}`) because a generator that produces on its own eventually discovers
/// a dropped receiver via the existing `tx.send` failure regardless of this
/// fix, silently hiding the leak the same way live traffic does on the real
/// harness (see task doc's "method note that cost an hour").
const IDLE_SSE_SCRIPT: &str = r#"{|req|
    .bus sub "task4b" | each {|e| {data: $e.value} } | to sse
}"#;

/// `test_engine` does not register `.bus sub`/`.bus pub` (no existing test
/// needs the bus), so build the engine directly rather than extending that
/// shared helper's command list for every other test.
fn idle_sse_engine() -> crate::Engine {
    let mut engine = crate::Engine::new().unwrap();
    engine
        .add_commands(vec![
            Box::new(ToSse {}),
            Box::new(BusSubCommand::new(engine.bus.clone())),
            Box::new(BusPubCommand::new(engine.bus.clone())),
        ])
        .unwrap();
    engine
        .set_http_nu_const(&crate::engine::HttpNuOptions::default())
        .unwrap();
    // Matches production (main.rs's create_base_engine wires a real
    // interrupt onto the engine): a non-empty Signals here means
    // `.trigger()` actually does something, so a test that shares this
    // process-wide flag across requests (the pre-fix bug) has a real signal
    // to cross-trip, not a no-op `Signals::empty()`.
    engine.set_signals(Arc::new(std::sync::atomic::AtomicBool::new(false)));
    engine.parse_closure(IDLE_SSE_SCRIPT, None).unwrap();
    engine
}

/// Publish until `body` yields a data frame, retrying the publish each time:
/// `.bus sub` subscribes to a broadcast channel with no backlog, on a thread
/// spun up inside the request's own eval thread, so a publish made before
/// that subscription exists is simply missed.
async fn publish_until_received(
    bus: &crate::bus::Bus,
    body: &mut http_body_util::combinators::BoxBody<
        Bytes,
        Box<dyn std::error::Error + Send + Sync>,
    >,
) -> hyper::body::Frame<Bytes> {
    loop {
        bus.publish(
            "task4b",
            nu_protocol::Value::string("hi", nu_protocol::Span::unknown()),
        );
        match tokio::time::timeout(Duration::from_millis(50), body.frame()).await {
            Ok(Some(Ok(frame))) if frame.is_data() => return frame,
            Ok(other) => panic!("expected SSE data frame, got: {other:?}"),
            Err(_) => continue, // no subscriber registered yet; publish again
        }
    }
}

/// A client that goes away (body dropped without a graceful close -- what a
/// killed curl looks like server-side) must free the request's job. Before
/// the per-connection Signals fix, nothing ever cancelled it: the job sat in
/// the table, its thread parked in a `.cat`/`.last`-equivalent blocking
/// read, for the life of the server.
#[tokio::test]
async fn test_client_disconnect_kills_job() {
    let engine = idle_sse_engine();
    let jobs = engine.state.jobs.clone();
    let bus = engine.bus.clone();

    let req = Request::builder()
        .method("GET")
        .uri("/sse")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(
        Arc::new(ArcSwap::from_pointee(engine)),
        None,
        default_config(),
        req,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);

    let mut body = resp.into_body();

    // Confirm the job is live and streaming, not just registered.
    publish_until_received(&bus, &mut body).await;

    assert_eq!(
        jobs.lock().unwrap().iter().count(),
        1,
        "job should be registered while the request streams"
    );

    // Simulate the client going away: drop the body without draining to
    // completion or closing gracefully. Nothing more is published, so
    // `.bus sub` is now genuinely idle -- parked in its own signal-aware
    // wait, same as an idle `.cat --follow`.
    drop(body);

    // The disconnect watcher notices `stream_tx.closed()` and kills the job
    // asynchronously (a tokio task, not synchronous with the drop above);
    // poll briefly rather than assume a fixed delay.
    for _ in 0..50 {
        if jobs.lock().unwrap().iter().count() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("job was not removed from the jobs table after the client disconnected");
}

/// The per-request Signals must not cross-trip: killing one request's job on
/// disconnect must not interrupt a different, still-connected request. Before
/// the fix, every request's `ThreadJob` shared `engine.state.signals()`, so
/// this would have stopped both.
#[tokio::test]
async fn test_client_disconnect_does_not_interrupt_other_requests() {
    let engine = idle_sse_engine();
    let bus = engine.bus.clone();
    let engine = Arc::new(ArcSwap::from_pointee(engine));

    let req_a = Request::builder()
        .method("GET")
        .uri("/sse")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let req_b = Request::builder()
        .method("GET")
        .uri("/sse")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp_a = handle(engine.clone(), None, default_config(), req_a)
        .await
        .unwrap();
    let resp_b = handle(engine.clone(), None, default_config(), req_b)
        .await
        .unwrap();

    let mut body_a = resp_a.into_body();
    let mut body_b = resp_b.into_body();

    // Both requests subscribe to the same topic and both must receive the
    // confirmation publish before either is considered "live".
    let mut a_ready = false;
    let mut b_ready = false;
    while !(a_ready && b_ready) {
        bus.publish(
            "task4b",
            nu_protocol::Value::string("hi", nu_protocol::Span::unknown()),
        );
        if !a_ready {
            if let Ok(Some(Ok(frame))) =
                tokio::time::timeout(Duration::from_millis(50), body_a.frame()).await
            {
                assert!(frame.is_data());
                a_ready = true;
            }
        }
        if !b_ready {
            if let Ok(Some(Ok(frame))) =
                tokio::time::timeout(Duration::from_millis(50), body_b.frame()).await
            {
                assert!(frame.is_data());
                b_ready = true;
            }
        }
    }

    // A disconnects; B stays connected and idle (nothing published) in
    // between, same as the leak scenario.
    drop(body_a);
    tokio::time::sleep(Duration::from_millis(200)).await;

    // B must still be alive: publish once more and confirm B receives it,
    // not an error or a clean end from A's disconnect crossing over.
    bus.publish(
        "task4b",
        nu_protocol::Value::string("still alive", nu_protocol::Span::unknown()),
    );
    match tokio::time::timeout(Duration::from_secs(1), body_b.frame()).await {
        Ok(Some(Ok(frame))) if frame.is_data() => {}
        other => panic!("request B was interrupted by A's disconnect: {other:?}"),
    }
}

fn assert_timing_sequence(timings: &[(String, Duration)]) {
    // Check values arrive in sequence
    for (i, (value, _)) in timings.iter().enumerate() {
        assert_eq!(
            value,
            &(i + 1).to_string(),
            "Values should arrive in sequence"
        );
    }

    // Check each gap is roughly 100ms
    for i in 1..timings.len() {
        let gap = timings[i].1 - timings[i - 1].1;
        assert!(
            gap >= Duration::from_millis(50) && gap <= Duration::from_millis(300),
            "Gap between chunk {} and {} was {:?}, expected ~100ms",
            i,
            i + 1,
            gap
        );
    }
}

#[tokio::test]
async fn test_content_type_precedence() {
    // 1. Explicit header should take precedence
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
           {foo: "bar"} | metadata set { merge {'http.response': {headers: {"Content-Type": "text/plain"}}}}
       }"#,
    )));
    let req1 = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let resp1 = handle(engine.clone(), None, default_config(), req1)
        .await
        .unwrap();
    assert_eq!(resp1.headers()["content-type"], "text/plain");

    // 2. Pipeline metadata
    let req2 = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req| ls | to yaml }"#,
    )));
    let resp2 = handle(engine.clone(), None, default_config(), req2)
        .await
        .unwrap();
    assert_eq!(resp2.headers()["content-type"], "application/yaml");

    // 3. Record defaults to JSON
    let req3 = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req| {foo: "bar"} }"#,
    )));
    let resp3 = handle(engine.clone(), None, default_config(), req3)
        .await
        .unwrap();
    assert_eq!(resp3.headers()["content-type"], "application/json");

    // 4. Plain text defaults to text/html
    let req4 = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req| "Hello World"}"#,
    )));
    let resp4 = handle(engine.clone(), None, default_config(), req4)
        .await
        .unwrap();
    assert_eq!(resp4.headers()["content-type"], "text/html; charset=utf-8");

    // 5. Empty body has no Content-Type header
    let req5 = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(r#"{|req| null}"#)));
    let resp5 = handle(engine.clone(), None, default_config(), req5)
        .await
        .unwrap();
    assert!(
        resp5.headers().get("content-type").is_none(),
        "Empty body should not have Content-Type header"
    );

    // 6. Empty body defaults to 204 No Content
    let req6 = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(r#"{|req| null}"#)));
    let resp6 = handle(engine.clone(), None, default_config(), req6)
        .await
        .unwrap();
    assert_eq!(resp6.status(), 204, "Empty body should default to 204");
}

#[tokio::test]
async fn test_handle_bytestream() {
    // `to csv` returns a ByteStream with content-type text/csv
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req| ls | to csv }"#,
    )));

    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();

    // Verify CSV content type
    assert_eq!(resp.headers()["content-type"], "text/csv");

    // Collect and verify body
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let content = String::from_utf8(body.to_vec()).unwrap();

    // Basic CSV format validation
    assert!(content.contains("name"));
    assert!(content.contains("type"));
    assert!(content.contains(","));
}

/// A response whose stream finishes on its own must end: the body closes once
/// the closure is done producing. Timed, so a response left open fails here
/// instead of hanging the suite.
async fn finite_body(closure: &str) -> String {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(closure)));
    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let resp = handle(engine, None, default_config(), req).await.unwrap();
    let body = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        resp.into_body().collect(),
    )
    .await
    .expect("the closure finished, but the response body never ended")
    .unwrap()
    .to_bytes();
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn test_finite_list_stream_body_ends() {
    let body = finite_body(r#"{|req| 1..3 | each {|n| $"($n)\n" } }"#).await;
    assert_eq!(body, "1\n2\n3\n");
}

#[tokio::test]
async fn test_finite_byte_stream_body_ends() {
    // `to csv` returns a ByteStream
    let body = finite_body(r#"{|req| [[a]; [1]] | to csv }"#).await;
    assert_eq!(body, "a\n1\n");
}

#[tokio::test]
async fn test_handle_preserve_preamble() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"
        def do-foo [more: string] {
          "foo" + $more
        }

        {|req|
          do-foo $req.path
        }
        "#,
    )));

    let req = Request::builder()
        .uri("/bar")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();

    // Collect and verify body
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let content = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(content, "foo/bar");
}

#[tokio::test]
async fn test_handle_static() {
    let tmp = tempfile::tempdir().unwrap();
    let static_dir = tmp.path().join("static");
    std::fs::create_dir(&static_dir).unwrap();

    let css = "body { background: blue; }";
    std::fs::write(static_dir.join("styles.css"), css).unwrap();

    let engine = Arc::new(ArcSwap::from_pointee(test_engine(&format!(
        r#"{{|req| .static '{}' $req.path }}"#,
        static_dir.to_str().unwrap()
    ))));

    let req = Request::builder()
        .uri("/styles.css")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/css; charset=utf-8");

    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(String::from_utf8(body.to_vec()).unwrap(), css);
}

/// A request to the engine, with headers: status, headers and body back.
async fn ask(
    engine: &Arc<ArcSwap<crate::Engine>>,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
) -> (u16, hyper::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = handle(
        engine.clone(),
        None,
        default_config(),
        req.body(Empty::<Bytes>::new()).unwrap(),
    )
    .await
    .unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

fn header<'a>(headers: &'a hyper::HeaderMap, name: &str) -> &'a str {
    headers.get(name).map(|v| v.to_str().unwrap()).unwrap_or("")
}

/// A folder with site.css, big.bin and d/index.html, served by .static,
/// and /href giving .static-href's link to site.css.
fn static_site() -> (tempfile::TempDir, Arc<ArcSwap<crate::Engine>>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("static");
    std::fs::create_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("site.css"), "body { color: red; }\n".repeat(100)).unwrap();
    std::fs::write(dir.join("d/index.html"), "<p>d</p>").unwrap();
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(dir.join("big.bin"), big).unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(&format!(
        r#"{{|req| if $req.path == "/href" {{ .static-href '{0}' /site.css }} else {{ .static '{0}' $req.path --fallback (if $req.path == "/app/x" {{ "d/index.html" }}) }} }}"#,
        dir.to_str().unwrap()
    ))));
    (tmp, engine)
}

#[tokio::test]
async fn test_static_version_cache() {
    let (tmp, engine) = static_site();
    let (_, _, href) = ask(&engine, "GET", "/href", &[]).await;
    let href = String::from_utf8(href).unwrap();
    let v = href.strip_prefix("/site.css?v=").unwrap();
    assert_eq!(v.len(), 8);

    // The current hash is cached for a year
    let (status, h, _) = ask(&engine, "GET", &href, &[]).await;
    assert_eq!(
        (status, header(&h, "cache-control")),
        (200, "public, max-age=31536000, immutable")
    );
    // A missing or stale hash gets no-cache
    let (_, h, _) = ask(&engine, "GET", "/site.css", &[]).await;
    assert_eq!(header(&h, "cache-control"), "no-cache");
    let (_, h, _) = ask(&engine, "GET", "/site.css?v=00000000", &[]).await;
    assert_eq!(header(&h, "cache-control"), "no-cache");

    // After the file changes, the old hash is stale
    std::fs::write(tmp.path().join("static/site.css"), "body { color: blue; }").unwrap();
    let (_, h, _) = ask(&engine, "GET", &href, &[]).await;
    assert_eq!(header(&h, "cache-control"), "no-cache");
}

#[tokio::test]
async fn test_static_headers() {
    let (_tmp, engine) = static_site();
    let (status, h, body) = ask(&engine, "GET", "/site.css", &[]).await;
    assert_eq!(status, 200);
    assert_eq!(header(&h, "content-type"), "text/css; charset=utf-8");
    assert_eq!(header(&h, "x-content-type-options"), "nosniff");
    assert_eq!(header(&h, "accept-ranges"), "bytes");
    assert_eq!(header(&h, "vary"), "accept-encoding");
    assert_eq!(header(&h, "content-length"), body.len().to_string());
    assert!(header(&h, "last-modified").is_empty());
    assert_eq!(header(&h, "etag").len(), 18);

    // HEAD: the same headers, no body
    let (status, head, body) = ask(&engine, "HEAD", "/site.css", &[]).await;
    assert_eq!(
        (status, header(&head, "etag"), body.len()),
        (200, header(&h, "etag"), 0)
    );

    // Other methods
    let (status, h, _) = ask(&engine, "POST", "/site.css", &[]).await;
    assert_eq!((status, header(&h, "allow")), (405, "GET, HEAD"));
}

#[tokio::test]
async fn test_static_conditional() {
    let (_tmp, engine) = static_site();
    let (_, h, _) = ask(&engine, "GET", "/site.css", &[]).await;
    let etag = header(&h, "etag").to_string();

    let (status, h, body) = ask(&engine, "GET", "/site.css", &[("if-none-match", &etag)]).await;
    assert_eq!(
        (status, header(&h, "etag"), body.len()),
        (304, etag.as_str(), 0)
    );
    let weak = format!("W/{etag}");
    let (status, _, _) = ask(&engine, "GET", "/site.css", &[("if-none-match", &weak)]).await;
    assert_eq!(status, 304);
    let (status, _, _) = ask(
        &engine,
        "GET",
        "/site.css",
        &[("if-none-match", "\"other\"")],
    )
    .await;
    assert_eq!(status, 200);

    let (status, _, _) = ask(&engine, "GET", "/site.css", &[("if-match", "\"other\"")]).await;
    assert_eq!(status, 412);
    let (status, _, _) = ask(&engine, "GET", "/site.css", &[("if-match", &weak)]).await;
    assert_eq!(status, 412);
    let (status, _, _) = ask(&engine, "GET", "/site.css", &[("if-match", &etag)]).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn test_static_ranges() {
    let (tmp, engine) = static_site();
    let big = std::fs::read(tmp.path().join("static/big.bin")).unwrap();

    let (status, h, body) = ask(
        &engine,
        "GET",
        "/big.bin",
        &[("range", "bytes=100000-100099")],
    )
    .await;
    assert_eq!(status, 206);
    assert_eq!(header(&h, "content-range"), "bytes 100000-100099/300000");
    assert_eq!(body, big[100000..100100]);

    let (_, _, body) = ask(&engine, "GET", "/big.bin", &[("range", "bytes=-10")]).await;
    assert_eq!(body, big[299990..]);

    // Overlapping ranges are merged
    let (_, h, _) = ask(&engine, "GET", "/big.bin", &[("range", "bytes=0-9,5-19")]).await;
    assert_eq!(header(&h, "content-range"), "bytes 0-19/300000");

    // Several ranges: multipart/byteranges
    let (status, h, body) = ask(&engine, "GET", "/big.bin", &[("range", "bytes=0-1,10-11")]).await;
    assert_eq!(status, 206);
    assert!(header(&h, "content-type").starts_with("multipart/byteranges; boundary="));
    assert_eq!(header(&h, "content-length"), body.len().to_string());
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("content-range: bytes 0-1/300000"));
    assert!(body.contains("content-range: bytes 10-11/300000"));

    // Outside the file
    let (status, h, _) = ask(&engine, "GET", "/big.bin", &[("range", "bytes=400000-")]).await;
    assert_eq!(
        (status, header(&h, "content-range")),
        (416, "bytes */300000")
    );

    // If-Range naming another version: the whole file
    let (status, _, body) = ask(
        &engine,
        "GET",
        "/big.bin",
        &[("range", "bytes=0-9"), ("if-range", "\"old\"")],
    )
    .await;
    assert_eq!((status, body.len()), (200, 300000));

    // The whole file, streamed
    let (_, _, body) = ask(&engine, "GET", "/big.bin", &[]).await;
    assert_eq!(body, big);

    // A small file, which is in memory
    let css = std::fs::read(tmp.path().join("static/site.css")).unwrap();
    let (status, h, body) = ask(&engine, "GET", "/site.css", &[("range", "bytes=1-3")]).await;
    assert_eq!((status, header(&h, "content-length")), (206, "3"));
    assert_eq!(body, css[1..4]);
    let (_, h, body) = ask(&engine, "GET", "/site.css", &[("range", "bytes=0-0,2-2")]).await;
    assert_eq!(header(&h, "content-length"), body.len().to_string());
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains(&format!("content-range: bytes 2-2/{}", css.len())));
}

#[tokio::test]
async fn test_static_brotli() {
    let (tmp, engine) = static_site();
    let css = std::fs::read(tmp.path().join("static/site.css")).unwrap();
    let (_, plain, _) = ask(&engine, "GET", "/site.css", &[]).await;
    assert_eq!(header(&plain, "content-encoding"), "");
    let (_, refused, _) = ask(
        &engine,
        "GET",
        "/site.css",
        &[("accept-encoding", "br;q=0, gzip")],
    )
    .await;
    assert_eq!(header(&refused, "content-encoding"), "");
    let (status, h, body) = ask(&engine, "GET", "/site.css", &[("accept-encoding", "br")]).await;
    assert_eq!((status, header(&h, "content-encoding")), (200, "br"));
    let plain_etag = header(&plain, "etag").trim_end_matches('"');
    assert_eq!(header(&h, "etag"), format!("{plain_etag}-br\""));
    let mut out = Vec::new();
    brotli::BrotliDecompress(&mut body.as_slice(), &mut out).unwrap();
    assert_eq!(out, css);
    // Not for binary files
    let (_, h, _) = ask(&engine, "GET", "/big.bin", &[("accept-encoding", "br")]).await;
    assert_eq!(header(&h, "content-encoding"), "");
}

#[tokio::test]
async fn test_static_paths() {
    let (_tmp, engine) = static_site();
    // A directory without its slash goes to the slash, relative
    let (status, h, _) = ask(&engine, "GET", "/d?x=1", &[]).await;
    assert_eq!((status, header(&h, "location")), (308, "d/?x=1"));
    let (status, h, body) = ask(&engine, "GET", "/d/", &[]).await;
    assert_eq!(
        (status, header(&h, "content-type"), body.as_slice()),
        (200, "text/html; charset=utf-8", b"<p>d</p>".as_slice())
    );
    // Leaving the folder
    for uri in [
        "/../site.css",
        "/%2e%2e/site.css",
        "/d/%2e%2e/%2e%2e/etc/passwd",
    ] {
        let (status, _, _) = ask(&engine, "GET", uri, &[]).await;
        assert_eq!(status, 404, "{uri}");
    }
    // Missing, and the fallback
    let (status, _, _) = ask(&engine, "GET", "/nope.css", &[]).await;
    assert_eq!(status, 404);
    let (status, _, body) = ask(&engine, "GET", "/app/x", &[]).await;
    assert_eq!((status, body.as_slice()), (200, b"<p>d</p>".as_slice()));
}

fn test_engine(script: &str) -> crate::Engine {
    test_engine_with_dev(script, false)
}

fn test_engine_with_dev(script: &str, dev: bool) -> crate::Engine {
    let mut engine = crate::Engine::new().unwrap();
    engine
        .add_commands(vec![
            Box::new(StaticCommand::new()),
            Box::new(StaticHrefCommand::new()),
            Box::new(ToSse {}),
            Box::new(MjCommand::new()),
            Box::new(PrintCommand::new()),
        ])
        .unwrap();
    engine
        .set_http_nu_const(&crate::engine::HttpNuOptions {
            dev,
            ..Default::default()
        })
        .unwrap();
    engine.parse_closure(script, None).unwrap();
    engine
}

#[tokio::test]
async fn test_handle_binary_value() {
    // Test data: simple binary content (PNG-like header and some bytes)
    let expected_binary = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
        0xFF, 0xAA, 0xBB, 0xCC, 0xDD, // Additional bytes
    ];

    // Create engine that returns a binary value directly
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
        0x[89 50 4E 47 0D 0A 1A 0A FF AA BB CC DD] | metadata set { merge {'http.response': {
            headers: {"Content-Type": "application/octet-stream"}
        }}}
    }"#,
    )));

    let req = Request::builder()
        .uri("/binary-value")
        .body(Empty::<Bytes>::new())
        .unwrap();

    // Currently this will panic, but after fixing it should return a response
    let resp = handle(engine, None, default_config(), req).await.unwrap();

    // Assert proper content type
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "application/octet-stream");

    // Assert binary content matches exactly
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body.to_vec(), expected_binary);
}

#[tokio::test]
async fn test_handle_missing_header_error() {
    // Test script that tries to access missing header - reproduces the exact error from logs
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            let host = $req.headers.host
            $"Host: ($host)"
        }"#,
    )));

    // Create request without host header
    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    // This should fail currently - the Nu script tries to access missing column 'host'
    let resp = handle(engine, None, default_config(), req).await.unwrap();

    // After fixing, this should return 500 with error message instead of hanging
    assert_eq!(resp.status(), 500);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body_str = String::from_utf8(body.to_vec()).unwrap();
    assert!(body_str.contains("Script error"));
}

#[tokio::test]
async fn test_handle_script_panic() {
    // Test script that panics deliberately
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            error make {msg: "Deliberate panic for testing"}
        }"#,
    )));

    let req = Request::builder()
        .uri("/panic")
        .body(Empty::<Bytes>::new())
        .unwrap();

    // This should return 500 instead of hanging/crashing the thread
    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 500);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body_str = String::from_utf8(body.to_vec()).unwrap();
    assert!(body_str.contains("Script error") || body_str.contains("Script panic"));
}

#[tokio::test]
async fn test_handle_nu_shell_column_error() {
    // Test script with different Nu shell column access errors
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            let auth = $req.headers.authorization.bearer
            $"Auth: ($auth)"
        }"#,
    )));

    let req = Request::builder()
        .uri("/auth")
        .body(Empty::<Bytes>::new())
        .unwrap();

    // Should return 500 error instead of thread panic
    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 500);
}

#[tokio::test]
async fn test_handle_script_runtime_error() {
    // Test script with runtime errors (division by zero, etc)
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            let result = (10 / 0)
            $"Result: ($result)"
        }"#,
    )));

    let req = Request::builder()
        .uri("/divide")
        .body(Empty::<Bytes>::new())
        .unwrap();

    // Should gracefully handle runtime errors
    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 500);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body_str = String::from_utf8(body.to_vec()).unwrap();
    assert!(body_str.contains("Script error"));
}

#[tokio::test]
async fn test_multi_value_set_cookie_headers() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            "cookies set" | metadata set { merge {'http.response': {
                status: 200
                headers: {
                    "Set-Cookie": ["session=abc123; Path=/; HttpOnly", "token=xyz789; Path=/; Secure"]
                }
            }}}
        }"#,
    )));

    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 200);

    // Verify we have two separate Set-Cookie headers
    let set_cookie_headers: Vec<_> = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();

    assert_eq!(set_cookie_headers.len(), 2);
    assert!(set_cookie_headers.contains(&"session=abc123; Path=/; HttpOnly"));
    assert!(set_cookie_headers.contains(&"token=xyz789; Path=/; Secure"));
}

#[tokio::test]
async fn test_handle_mj_template() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
        {items: [1, 2, 3], name: "test&foo"} | .mj --inline "
{%- for i in items -%}
  {%- if i == 2 %}{% continue %}{% endif -%}
  {{ i }}
{%- endfor %}
{{ name|urlencode }}
{{ items|tojson }}"
    }"#,
    )));

    let req = Request::builder()
        .method("GET")
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 200);

    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    // Tests: loop_controls (continue skips 2), urlencode, tojson
    assert!(body.contains("13")); // 1 and 3, skipped 2
    assert!(body.contains("test%26foo")); // urlencode
    assert!(body.contains("[1, 2, 3]") || body.contains("[1,2,3]")); // tojson
}

#[tokio::test]
async fn test_handle_html_record() {
    let engine = test_engine(r#"{|req| {__html: "<div>hello</div>"} }"#);

    let req = Request::builder()
        .method("GET")
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(
        Arc::new(ArcSwap::from_pointee(engine)),
        None,
        default_config(),
        req,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );

    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(body, "<div>hello</div>");
}

#[tokio::test]
async fn test_cookie_set_secure_defaults() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            use http-nu/http *
            "OK" | cookie set "session" "abc123"
        }"#,
    )));

    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 200);

    let set_cookie: Vec<_> = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();

    assert_eq!(set_cookie.len(), 1);
    let cookie = &set_cookie[0];
    assert!(cookie.contains("session=abc123"));
    assert!(cookie.contains("Path=/"));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("Secure"));
    assert!(cookie.contains("SameSite=Lax"));
}

#[tokio::test]
async fn test_cookie_set_dev_mode_omits_secure() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine_with_dev(
        r#"{|req|
            use http-nu/http *
            "OK" | cookie set "session" "abc123"
        }"#,
        true,
    )));

    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    let cookie = resp.headers().get("set-cookie").unwrap().to_str().unwrap();

    assert!(cookie.contains("session=abc123"));
    assert!(cookie.contains("HttpOnly"));
    assert!(!cookie.contains("Secure"));
}

#[tokio::test]
async fn test_cookie_set_accumulates() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            use http-nu/http *
            "OK" | cookie set "session" "abc123" | cookie set "theme" "dark" --no-httponly
        }"#,
    )));

    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();
    assert_eq!(resp.status(), 200);

    let set_cookie: Vec<_> = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();

    assert_eq!(set_cookie.len(), 2);
    assert!(set_cookie
        .iter()
        .any(|c| c.contains("session=abc123") && c.contains("HttpOnly")));
    assert!(set_cookie
        .iter()
        .any(|c| c.contains("theme=dark") && !c.contains("HttpOnly")));
}

#[tokio::test]
async fn test_cookie_delete() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req|
            use http-nu/http *
            "OK" | cookie set "session" "abc123" | cookie delete "old_token"
        }"#,
    )));

    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();

    let resp = handle(engine, None, default_config(), req).await.unwrap();

    let set_cookie: Vec<_> = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();

    assert_eq!(set_cookie.len(), 2);
    assert!(set_cookie.iter().any(|c| c.contains("session=abc123")));
    assert!(set_cookie
        .iter()
        .any(|c| c.contains("old_token=") && c.contains("Max-Age=0")));
}

type TestResponse = hyper::Response<
    http_body_util::combinators::BoxBody<Bytes, Box<dyn std::error::Error + Send + Sync>>,
>;

async fn response_set_response(script: &str) -> TestResponse {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(script)));
    let req = Request::builder()
        .uri("/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    handle(engine, None, default_config(), req).await.unwrap()
}

fn header_values(resp: &TestResponse, name: &str) -> Vec<String> {
    resp.headers()
        .get_all(name)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn test_response_set_status() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "Not Found" | response set {status: 404}
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 404);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body, "Not Found");
}

#[tokio::test]
async fn test_response_set_headers() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "" | response set {status: 302 headers: {location: "/login", x-a: "1"}}
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    assert_eq!(header_values(&resp, "location"), vec!["/login"]);
    assert_eq!(header_values(&resp, "x-a"), vec!["1"]);
}

#[tokio::test]
async fn test_response_set_after_cookie_set_keeps_cookie() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "Created" | cookie set "session" "abc123" | response set {status: 201}
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 201);
    let cookies = header_values(&resp, "set-cookie");
    assert_eq!(cookies.len(), 1);
    assert!(cookies[0].contains("session=abc123"));
}

#[tokio::test]
async fn test_response_set_before_cookie_set_keeps_status() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "Created" | response set {status: 201} | cookie set "session" "abc123"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 201);
    assert_eq!(header_values(&resp, "set-cookie").len(), 1);
}

#[tokio::test]
async fn test_response_set_keeps_content_type() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            {a: 1} | to yaml | response set {status: 404}
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 404);
    assert_eq!(
        header_values(&resp, "content-type"),
        vec!["application/yaml"]
    );
}

#[tokio::test]
async fn test_response_set_header_replaces_any_case() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "OK" | response set {headers: {X-Thing: "1"}} | response set {headers: {x-thing: "2"}}
        }"#,
    )
    .await;
    assert_eq!(header_values(&resp, "x-thing"), vec!["2"]);
}

#[tokio::test]
async fn test_response_set_set_cookie_accumulates() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "OK" | cookie set "session" "abc123" | response set {headers: {set-cookie: "theme=dark"}}
        }"#,
    )
    .await;
    let cookies = header_values(&resp, "set-cookie");
    assert_eq!(cookies.len(), 2);
    assert!(cookies.iter().any(|c| c.contains("session=abc123")));
    assert!(cookies.iter().any(|c| c == "theme=dark"));
}

#[tokio::test]
async fn test_response_redirect() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "" | response redirect "/login"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    assert_eq!(header_values(&resp, "location"), vec!["/login"]);
}

#[tokio::test]
async fn test_response_redirect_status() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "" | response redirect "/" --status 303
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 303);
    assert_eq!(header_values(&resp, "location"), vec!["/"]);
}

#[tokio::test]
async fn test_response_redirect_drops_body() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "password=hunter2" | response redirect "/login"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    assert_eq!(header_values(&resp, "location"), vec!["/login"]);
    assert!(header_values(&resp, "content-type").is_empty());
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(body.is_empty());
}

#[tokio::test]
async fn test_response_redirect_alone_in_handler() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            response redirect "/login"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    assert_eq!(header_values(&resp, "location"), vec!["/login"]);
    assert!(header_values(&resp, "content-type").is_empty());
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(body.is_empty());
}

#[tokio::test]
async fn test_response_redirect_after_cookie_set_on_null_keeps_cookie() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            null | cookie set "session" "abc123" | response redirect "/"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    let cookies = header_values(&resp, "set-cookie");
    assert_eq!(cookies.len(), 1);
    assert!(cookies[0].contains("session=abc123"));
}

#[tokio::test]
async fn test_response_redirect_after_cookie_set_keeps_cookie() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "" | cookie set "session" "abc123" | response redirect "/"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    assert_eq!(header_values(&resp, "location"), vec!["/"]);
    let cookies = header_values(&resp, "set-cookie");
    assert_eq!(cookies.len(), 1);
    assert!(cookies[0].contains("session=abc123"));
}

#[tokio::test]
async fn test_response_redirect_replaces_location() {
    let resp = response_set_response(
        r#"{|req|
            use http-nu/http *
            "" | response set {headers: {Location: "/old"}} | response redirect "/new"
        }"#,
    )
    .await;
    assert_eq!(resp.status(), 302);
    assert_eq!(header_values(&resp, "location"), vec!["/new"]);
}

/// Panics, as a bug in a command would.
#[derive(Clone)]
struct PanicCommand;

impl nu_protocol::engine::Command for PanicCommand {
    fn name(&self) -> &str {
        "test panic"
    }

    fn signature(&self) -> nu_protocol::Signature {
        nu_protocol::Signature::build("test panic")
    }

    fn description(&self) -> &str {
        "Panics."
    }

    fn run(
        &self,
        _engine_state: &nu_protocol::engine::EngineState,
        _stack: &mut nu_protocol::engine::Stack,
        _call: &nu_protocol::engine::Call,
        _input: nu_protocol::PipelineData,
    ) -> Result<nu_protocol::PipelineData, nu_protocol::ShellError> {
        panic!("a command's own bug")
    }
}

/// The threads that run closures are kept for later requests, so what a panic
/// leaves on one must not hold up its own response, or the next request.
#[tokio::test]
async fn test_requests_answered_after_a_panic() {
    let mut engine = crate::Engine::new().unwrap();
    engine.add_commands(vec![Box::new(PanicCommand)]).unwrap();
    engine
        .parse_closure(
            r#"{|req| if $req.path == "/panic" { test panic } else { "fine" } }"#,
            None,
        )
        .unwrap();
    let engine = Arc::new(ArcSwap::from_pointee(engine));

    for (path, status) in [("/panic", 500), ("/", 200), ("/panic", 500), ("/", 200)] {
        let req = Request::builder()
            .uri(path)
            .body(Empty::<Bytes>::new())
            .unwrap();
        let resp = tokio::time::timeout(
            Duration::from_secs(5),
            handle(engine.clone(), None, default_config(), req),
        )
        .await
        .unwrap_or_else(|_| panic!("{path} was never answered"))
        .unwrap();
        assert_eq!(resp.status(), status, "{path}");
    }
}

/// More slow requests than the threads that are kept, and a quick one that
/// must not wait for any of them.
#[tokio::test]
async fn test_slow_requests_do_not_hold_up_others() {
    let engine = Arc::new(ArcSwap::from_pointee(test_engine(
        r#"{|req| if $req.path == "/slow" { sleep 2sec }; $req.path }"#,
    )));
    let get = |path: &str| {
        let req = Request::builder()
            .uri(path)
            .body(Empty::<Bytes>::new())
            .unwrap();
        handle(engine.clone(), None, default_config(), req)
    };

    // two rounds: on new threads, then on the ones the first round left
    for _ in 0..2 {
        let start = std::time::Instant::now();
        let slow: Vec<_> = (0..100).map(|_| tokio::spawn(get("/slow"))).collect();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(get("/").await.unwrap().status(), 200);
        assert!(
            start.elapsed() < Duration::from_millis(1500),
            "a quick request waited {:?} behind slow ones",
            start.elapsed()
        );
        for resp in slow {
            assert_eq!(resp.await.unwrap().unwrap().status(), 200);
        }
    }
}
