use std::path::PathBuf;
use std::process;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::time::timeout;

// How long a test waits for http-nu to print its address. A busy CI runner
// has taken over 5 seconds to start one with a store; a server that starts
// promptly returns at once, so the margin costs nothing.
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Path to a binary built by another workspace member, such as nu_plugin_test.
/// Cargo only names this package's own binaries (CARGO_BIN_EXE_*), and they
/// sit in the same folder as the other members' binaries.
fn workspace_bin(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_http-nu"))
        .with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

struct TestServer {
    child: Child,
    address: String,
}

impl TestServer {
    async fn new(addr: &str, closure: &str, tls: bool) -> Self {
        Self::new_with_options(addr, closure, tls, &[], None, false, &[]).await
    }

    /// A server started with extra command line arguments, such as
    /// `--tls` with a certificate of its own.
    async fn new_with_args(addr: &str, closure: &str, args: &[&str]) -> Self {
        Self::new_with_options(addr, closure, false, &[], None, false, args).await
    }

    async fn new_with_plugins(
        addr: &str,
        closure: &str,
        tls: bool,
        plugins: &[std::path::PathBuf],
    ) -> Self {
        Self::new_with_options(addr, closure, tls, plugins, None, false, &[]).await
    }

    async fn new_with_store(addr: &str, closure: &str, store_path: &std::path::Path) -> Self {
        Self::new_with_options(addr, closure, false, &[], Some(store_path), false, &[]).await
    }

    async fn new_with_store_and_services(
        addr: &str,
        closure: &str,
        store_path: &std::path::Path,
    ) -> Self {
        Self::new_with_options(addr, closure, false, &[], Some(store_path), true, &[]).await
    }

    async fn new_with_options(
        addr: &str,
        closure: &str,
        tls: bool,
        plugins: &[std::path::PathBuf],
        store_path: Option<&std::path::Path>,
        services: bool,
        args: &[&str],
    ) -> Self {
        let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
        cmd.arg("--log-format").arg("jsonl");

        // Add plugin arguments first
        for plugin in plugins {
            cmd.arg("--plugin").arg(plugin);
        }

        // Add store path if provided
        if let Some(path) = store_path {
            cmd.arg("--store").arg(path);
            if services {
                cmd.arg("--services");
            }
        }

        cmd.arg(addr).arg("-c").arg(closure);
        cmd.args(args);

        if tls {
            cmd.arg("--tls").arg("tests/combined.pem");
        }

        let mut child = cmd
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("Failed to start http-nu server");

        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

        // Spawn tasks to read output
        let mut addr_tx = Some(addr_tx);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                eprintln!("[HTTP-NU STDOUT] {line}");
                if addr_tx.is_some() {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                        if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                            if let Some(tx) = addr_tx.take() {
                                let _ = tx.send(addr_str.trim().to_string());
                            }
                        }
                    }
                }
            }
        });

        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                eprintln!("[HTTP-NU STDERR] {line}");
            }
        });

        let address = timeout(START_WAIT, addr_rx)
            .await
            .expect("Failed to get address from http-nu server")
            .expect("Channel closed before address received");

        Self { child, address }
    }

    async fn curl(&self, path: &str) -> process::Output {
        let mut cmd = tokio::process::Command::new("curl");
        if self.address.starts_with('/') {
            cmd.arg("--unix-socket").arg(&self.address);
            cmd.arg(format!("http://localhost{path}"));
        } else {
            cmd.arg(format!("{}{path}", self.address));
        }
        cmd.output().await.expect("Failed to execute curl")
    }

    async fn curl_tls(&self, path: &str) -> process::Output {
        // Extract port from address format "https://127.0.0.1:8080"
        let port = self.address.split(':').next_back().unwrap();
        let mut cmd = tokio::process::Command::new("curl");
        cmd.arg("--cacert")
            .arg("tests/cert.pem")
            .arg("--resolve")
            .arg(format!("localhost:{port}:127.0.0.1"))
            .arg(format!("https://localhost:{port}{path}"));

        cmd.output().await.expect("Failed to execute curl")
    }

    fn send_ctrl_c(&mut self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{kill, Signal};
            use nix::unistd::Pid;

            let pid = Pid::from_raw(self.child.id().expect("child id") as i32);
            kill(pid, Signal::SIGINT).expect("failed to send SIGINT");
        }
        #[cfg(not(unix))]
        {
            // On Windows, use forceful termination since console Ctrl+C handling
            // requires special setup that our server doesn't have
            let _ = self.child.start_kill();
        }
    }

    fn send_sigterm(&mut self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{kill, Signal};
            use nix::unistd::Pid;

            let pid = Pid::from_raw(self.child.id().expect("child id") as i32);
            kill(pid, Signal::SIGTERM).expect("failed to send SIGTERM");
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.start_kill();
        }
    }

    async fn wait_for_exit(&mut self) -> std::process::ExitStatus {
        use tokio::time::{timeout, Duration};
        timeout(Duration::from_secs(5), self.child.wait())
            .await
            .expect("server did not exit in time")
            .expect("failed waiting for child")
    }

    fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if !self.has_exited() {
            let _ = self.child.start_kill();
        }
    }
}

/// Test server with stdin support for dynamic script reloading
struct TestServerWithStdin {
    child: Child,
    address: String,
    stdin: Option<ChildStdin>,
}

impl TestServerWithStdin {
    /// Spawn the server process and return handles, but don't send any script yet.
    /// The server will wait for a valid script before emitting the "start" message.
    /// Note: This uses -w flag for watch mode (required for stdin to work).
    fn spawn(addr: &str, tls: bool) -> (Child, ChildStdin, tokio::sync::oneshot::Receiver<String>) {
        Self::spawn_with_watch(addr, tls)
    }

    /// Spawn the server with -w flag for watch mode
    fn spawn_with_watch(
        addr: &str,
        tls: bool,
    ) -> (Child, ChildStdin, tokio::sync::oneshot::Receiver<String>) {
        let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
        cmd.arg("--log-format").arg("jsonl");
        cmd.arg(addr).arg("-").arg("-w");

        if tls {
            cmd.arg("--tls").arg("tests/combined.pem");
        }

        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("Failed to start http-nu server");

        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

        // Spawn tasks to read output
        let mut addr_tx = Some(addr_tx);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                eprintln!("[HTTP-NU STDOUT] {line}");
                if addr_tx.is_some() {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                        if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                            if let Some(tx) = addr_tx.take() {
                                let _ = tx.send(addr_str.trim().to_string());
                            }
                        }
                    }
                }
            }
        });

        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                eprintln!("[HTTP-NU STDERR] {line}");
            }
        });

        (child, stdin, addr_rx)
    }

    async fn write_script(&mut self, script: &str) {
        let stdin = self.stdin.as_mut().expect("stdin already closed");
        stdin
            .write_all(script.as_bytes())
            .await
            .expect("Failed to write script to stdin");
        stdin
            .write_all(b"\0")
            .await
            .expect("Failed to write null terminator to stdin");
        stdin.flush().await.expect("Failed to flush stdin");
    }

    async fn close_stdin(&mut self) {
        self.stdin.take();
    }

    async fn curl_get(&self) -> String {
        let mut cmd = tokio::process::Command::new("curl");
        cmd.arg("-s").arg(format!("{}/", self.address));
        let output = cmd.output().await.expect("Failed to execute curl");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }
}

impl Drop for TestServerWithStdin {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

#[tokio::test]
async fn test_server_startup_and_shutdown() {
    let _server = TestServer::new("127.0.0.1:0", "{|req| $req.method}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_server_unix_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("test.sock");
    let socket_path_str = socket_path.to_str().unwrap();
    let server = TestServer::new(socket_path_str, "{|req| $req.method}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let output = server.curl("").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "GET");
}

#[tokio::test]
async fn test_server_tcp_socket() {
    let server = TestServer::new("127.0.0.1:0", "{|req| $req.method}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let output = server.curl("").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "GET");
}

#[tokio::test]
async fn test_server_tls_socket() {
    let server = TestServer::new("127.0.0.1:0", "{|req| $req.method}", true).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let output = server.curl_tls("").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "GET");
}

/// A GET over TLS that trusts tests/mtls-ca.pem for the server's certificate
/// and, given `client`, sends that PEM's certificate and key. Returns the
/// whole response, or the error that ended the connection.
async fn mtls_get(address: &str, client: Option<&str>) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;

    let pem = |path: &str| std::io::BufReader::new(std::fs::File::open(path).unwrap());
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_pemfile::certs(&mut pem("tests/mtls-ca.pem")) {
        roots.add(cert.unwrap()).unwrap();
    }
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots);
    let config = match client {
        Some(path) => {
            let certs = rustls_pemfile::certs(&mut pem(path))
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let key = rustls_pemfile::private_key(&mut pem(path))
                .unwrap()
                .unwrap();
            builder.with_client_auth_cert(certs, key).unwrap()
        }
        None => builder.with_no_client_auth(),
    };

    let port = address.split(':').next_back().unwrap();
    let tcp = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}")).await?;
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
        .connect(name, tcp)
        .await?;
    tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut response = String::new();
    tls.read_to_string(&mut response).await?;
    Ok(response)
}

/// True when the server refused the connection with the TLS alert `alert`,
/// such as CertificateRequired or UnknownCA, before any response.
fn refused(response: &std::io::Result<String>, alert: &str) -> bool {
    matches!(response, Err(e) if format!("{e:?}").contains(alert))
}

#[tokio::test]
async fn test_server_mtls_client_cert_required() {
    let server = TestServer::new_with_args(
        "127.0.0.1:0",
        "{|req| $req.client_cert.subject}",
        &[
            "--tls",
            "tests/mtls-server.pem",
            "--tls-client-ca",
            "tests/mtls-ca.pem",
        ],
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    // A certificate from the trusted authority reaches the handler.
    let response = mtls_get(&server.address, Some("tests/mtls-alice.pem")).await;
    let response = response.expect("alice's certificate was refused");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("CN=alice"), "{response}");

    // No certificate, or one from another authority, is refused in the
    // handshake.
    let response = mtls_get(&server.address, None).await;
    assert!(refused(&response, "CertificateRequired"), "{response:?}");
    let response = mtls_get(&server.address, Some("tests/mtls-mallory.pem")).await;
    assert!(refused(&response, "UnknownCA"), "{response:?}");
}

#[tokio::test]
async fn test_server_mtls_client_cert_optional() {
    let server = TestServer::new_with_args(
        "127.0.0.1:0",
        r#"{|req| $req.client_cert?.subject? | default "no client certificate"}"#,
        &[
            "--tls",
            "tests/mtls-server.pem",
            "--tls-client-ca",
            "tests/mtls-ca.pem",
            "--tls-client-optional",
        ],
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    // Without a certificate the request reaches the handler, with no
    // $req.client_cert.
    let response = mtls_get(&server.address, None).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("no client certificate"), "{response}");

    let response = mtls_get(&server.address, Some("tests/mtls-alice.pem")).await;
    assert!(response.unwrap().contains("CN=alice"));

    // A certificate from another authority is still refused.
    let response = mtls_get(&server.address, Some("tests/mtls-mallory.pem")).await;
    assert!(refused(&response, "UnknownCA"), "{response:?}");
}

#[tokio::test]
async fn test_server_tls_idle_client_does_not_block_others() {
    // A client that connects and never starts its TLS handshake must not hold
    // up the clients after it.
    let server = TestServer::new("127.0.0.1:0", "{|req| $req.method}", true).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let port = server.address.split(':').next_back().unwrap();
    let _idle = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("Failed to connect the idle client");

    let output = timeout(std::time::Duration::from_secs(5), server.curl_tls(""))
        .await
        .expect("A client that never started its handshake blocked the next one");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "GET");
}

#[tokio::test]
async fn test_server_static_files() {
    let tmp = tempfile::tempdir().unwrap();
    let file_path = tmp.path().join("test.txt");
    std::fs::write(&file_path, "Hello from static file").unwrap();

    let closure = format!(
        "{{|req| .static '{}' $req.path }}",
        tmp.path().to_str().unwrap()
    );
    let server = TestServer::new("127.0.0.1:0", &closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let output = server.curl("/test.txt").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "Hello from static file");
}

#[tokio::test]
async fn test_server_static_files_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let index_path = tmp.path().join("index.html");
    std::fs::write(&index_path, "fallback page").unwrap();

    let closure = format!(
        "{{|req| .static '{}' $req.path --fallback 'index.html' }}",
        tmp.path().to_str().unwrap()
    );
    let server = TestServer::new("127.0.0.1:0", &closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let output = server.curl("/missing/route").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "fallback page");
}

#[tokio::test]
async fn test_server_reverse_proxy() {
    // Start a backend server that echoes the method, path, query, and a custom header.
    let backend = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            let method = $req.method
            let path = $req.path
            let query = ($req.query | get foo | default 'none')
            let header = ($req.headers | get "x-custom-header" | default "not-found")
            $"Backend: ($method) ($path) ($query) ($header)"
        }"#,
        false,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server that forwards to the backend with a custom header.
    let proxy_closure = format!(
        r#"{{|req| .reverse-proxy "{}" {{ headers: {{ "x-custom-header": "proxy-added" }} }} }}"#,
        backend.address
    );
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Test basic proxying with a query parameter.
    let output = proxy.curl("/test?foo=bar").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "Backend: GET /test bar proxy-added");
}

#[cfg(unix)]
#[tokio::test]
async fn test_server_reverse_proxy_unix_socket() {
    // Start a backend server on a UNIX domain socket.
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("backend.sock");
    let socket_path_str = socket_path.to_str().unwrap();
    let backend = TestServer::new(
        socket_path_str,
        r#"{|req| $"Backend: ($req.method) ($req.path) ($req.query.foo) ($in)"}"#,
        false,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server that forwards to it with a unix: target.
    let proxy_closure = format!(r#"{{|req| .reverse-proxy "unix:{}" }}"#, backend.address);
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // The path, query and body reach the backend.
    let mut cmd = tokio::process::Command::new("curl");
    cmd.arg("-s")
        .arg("-d")
        .arg("hello")
        .arg(format!("{}/test?foo=bar", proxy.address));
    let output = cmd.output().await.unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "Backend: POST /test bar hello");
}

#[tokio::test]
async fn test_server_reverse_proxy_strip_prefix() {
    // Start a backend server that returns the request path.
    let backend = TestServer::new("127.0.0.1:0", r#"{|req| $"Path: ($req.path)"}"#, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server with prefix stripping.
    let proxy_closure = format!(
        r#"{{|req| .reverse-proxy "{}" {{ strip_prefix: "/api" }} }}"#,
        backend.address
    );
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Test that the /api prefix is stripped from the request path.
    let output = proxy.curl("/api/users").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "Path: /users");
}

#[tokio::test]
async fn test_server_reverse_proxy_strip_prefix_ssrf() {
    // Start a backend server that returns the request path.
    let backend = TestServer::new("127.0.0.1:0", r#"{|req| $"Path: ($req.path)"}"#, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server with prefix stripping.
    let proxy_closure = format!(
        r#"{{|req| .reverse-proxy "{}" {{ strip_prefix: "/api" }} }}"#,
        backend.address
    );
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // A path like /api@evil.com/ after stripping "/api" becomes "@evil.com/".
    // Without sanitization, this produces "http://backend@evil.com/" which
    // sends the request to evil.com instead of the backend.
    let output = proxy.curl("/api@evil.com/").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "Path: /@evil.com/");
}

#[tokio::test]
async fn test_server_reverse_proxy_body_handling() {
    // Start a backend server that echoes the request body.
    let backend = TestServer::new("127.0.0.1:0", r#"{|req| $in}"#, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server that forwards the original request body.
    let proxy_closure = format!(r#"{{|req| .reverse-proxy "{}" }}"#, backend.address);
    let proxy_forward = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Test that the original request body is forwarded.
    let mut cmd = tokio::process::Command::new("curl");
    cmd.arg("-s")
        .arg("-d")
        .arg("forwarded")
        .arg(&proxy_forward.address);
    let output = cmd.output().await.expect("Failed to execute curl");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "forwarded");

    // Start a proxy server that overrides the request body.
    let proxy_closure = format!(
        r#"{{|req| "override" | .reverse-proxy "{}" }}"#,
        backend.address
    );
    let proxy_override = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Test that the request body is overridden.
    let mut cmd = tokio::process::Command::new("curl");
    cmd.arg("-s")
        .arg("-d")
        .arg("original")
        .arg(&proxy_override.address);
    let output = cmd.output().await.expect("Failed to execute curl");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "override");
}

#[tokio::test]
async fn test_server_reverse_proxy_host_header() {
    // Start a backend server that echoes the Host header.
    let backend =
        TestServer::new("127.0.0.1:0", r#"{|req| $req.headers | get "host"}"#, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server.
    let proxy_closure = format!(r#"{{|req| .reverse-proxy "{}" }}"#, backend.address);
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Test that the Host header is forwarded correctly.
    let mut cmd = tokio::process::Command::new("curl");
    cmd.arg("-s")
        .arg("-H")
        .arg("Host: example.com")
        .arg(&proxy.address);
    let output = cmd.output().await.expect("Failed to execute curl");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "example.com");
}

#[tokio::test]
async fn test_reverse_proxy_streaming() {
    // Start a backend server that streams data with delays
    let backend = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            1..3 | each {|i|
                sleep 100ms
                $"chunk-($i)\n"
            }
        }"#,
        false,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server
    let proxy_closure = format!(r#"{{|req| .reverse-proxy "{}" }}"#, backend.address);
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // First test: verify backend server streams properly on its own
    println!("Testing backend directly...");
    let backend_start = std::time::Instant::now();
    let mut backend_child = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--raw")
        .arg("-N") // --no-buffer
        .arg(&backend.address)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl for backend");

    let backend_stdout = backend_child.stdout.take().unwrap();
    use tokio::io::AsyncReadExt;
    let mut backend_reader = backend_stdout;
    let mut backend_first_byte = [0u8; 1];

    backend_reader
        .read_exact(&mut backend_first_byte)
        .await
        .unwrap();
    let backend_first_byte_time = backend_start.elapsed();

    let mut backend_remaining = Vec::new();
    backend_reader
        .read_to_end(&mut backend_remaining)
        .await
        .unwrap();
    let backend_total_time = backend_start.elapsed();

    backend_child.wait().await.unwrap();

    println!(
        "Backend - First byte: {:?}, Total: {:?}, Diff: {:?}",
        backend_first_byte_time,
        backend_total_time,
        backend_total_time.saturating_sub(backend_first_byte_time)
    );

    // Let's see what data we actually got
    let all_backend_data = [&backend_first_byte[..], &backend_remaining[..]].concat();
    println!(
        "Backend data: {:?}",
        String::from_utf8_lossy(&all_backend_data)
    );

    // Test to prove reverse proxy streams correctly
    // We'll measure when first byte arrives vs when request completes
    let start = std::time::Instant::now();
    let mut child = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--raw") // Don't parse chunked encoding
        .arg("-N") // --no-buffer
        .arg(&proxy.address)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl");

    // Read output as it arrives
    let stdout = child.stdout.take().unwrap();
    let mut reader = stdout;
    let mut first_byte = [0u8; 1];

    // Measure when first byte arrives
    reader.read_exact(&mut first_byte).await.unwrap();
    let first_byte_time = start.elapsed();

    // Read remaining output
    let mut remaining = Vec::new();
    reader.read_to_end(&mut remaining).await.unwrap();
    let total_time = start.elapsed();

    child.wait().await.unwrap();

    println!("First byte at: {first_byte_time:?}, Total time: {total_time:?}");

    // If proxy were streaming: first byte ~100ms, total ~300ms
    let time_difference = total_time.saturating_sub(first_byte_time);

    // Total time should be at least the backend processing time
    assert!(total_time >= std::time::Duration::from_millis(280));

    // For true streaming, there should be at least 150ms between first byte and completion
    assert!(
        time_difference >= std::time::Duration::from_millis(150),
        "Expected at least 150ms between first byte and completion for streaming. Got: {time_difference:?}"
    );
}

#[tokio::test]
async fn test_server_reverse_proxy_custom_query() {
    // Start a backend server that echoes the query parameters it receives.
    let backend = TestServer::new("127.0.0.1:0", r#"{|req| $req.query | to json}"#, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start a proxy server that modifies query parameters.
    let proxy_closure = format!(
        r#"{{|req| .reverse-proxy "{}" {{ query: ($req.query | upsert "context-id" "smidgeons" | reject "debug") }} }}"#,
        backend.address
    );
    let proxy = TestServer::new("127.0.0.1:0", &proxy_closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Test the query parameter modification.
    let mut cmd = tokio::process::Command::new("curl");
    cmd.arg("-s")
        .arg(format!("{}/test?page=1&debug=true&limit=10", proxy.address));

    let output = cmd.output().await.unwrap();
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    // Verify the query was modified: context-id added, debug removed, others preserved
    assert_eq!(json["context-id"], "smidgeons");
    assert_eq!(json["page"], "1");
    assert_eq!(json["limit"], "10");
    assert!(json.get("debug").is_none()); // debug should be removed
}

#[cfg(unix)]
#[tokio::test]
async fn test_server_tcp_graceful_shutdown() {
    let mut server = TestServer::new("127.0.0.1:0", "{|req| $req.method}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    server.send_ctrl_c();
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

#[cfg(unix)]
#[tokio::test]
async fn test_server_tls_graceful_shutdown() {
    let mut server = TestServer::new("127.0.0.1:0", "{|req| $req.method}", true).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    server.send_ctrl_c();
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

#[cfg(unix)]
#[tokio::test]
async fn test_server_unix_graceful_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("test_sigint.sock");
    let socket_path_str = socket_path.to_str().unwrap();
    let mut server = TestServer::new(socket_path_str, "{|req| $req.method}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    server.send_ctrl_c();
    let status = server.wait_for_exit().await;
    assert!(status.success());
    // The socket's file goes with the server.
    assert!(!socket_path.exists());
}

/// Tests that inflight requests complete during graceful shutdown.
/// Uses SIGTERM (not SIGINT) to avoid killing nushell jobs immediately.
#[cfg(unix)]
#[tokio::test]
async fn test_graceful_shutdown_waits_for_inflight_requests() {
    // Server with a 500ms delay in the response
    let mut server =
        TestServer::new("127.0.0.1:0", r#"{|req| sleep 500ms; "completed"}"#, false).await;

    // Start a request (will take 500ms to complete)
    // Use --retry and --retry-connrefused to handle slow server startup on CI
    let url = format!("{}/", server.address);
    let request_handle = tokio::spawn(async move {
        tokio::process::Command::new("curl")
            .arg("-s")
            .arg("--retry")
            .arg("3")
            .arg("--retry-delay")
            .arg("1")
            .arg("--retry-connrefused")
            .arg(&url)
            .output()
            .await
            .expect("curl failed")
    });

    // Give the request time to connect and start processing
    // Increased for CI environments (especially macOS) where timing can vary
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // Send SIGTERM to trigger graceful shutdown (doesn't kill nushell jobs like SIGINT)
    server.send_sigterm();

    // The request should complete successfully despite shutdown being triggered
    let output = request_handle.await.expect("request task panicked");
    assert!(output.status.success(), "curl failed: {output:?}");
    let body = String::from_utf8_lossy(&output.stdout);
    assert_eq!(body, "completed");

    // Server should exit cleanly
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

/// Tests that the server supports HTTP/1.1 connections
#[tokio::test]
async fn test_http1_support() {
    let mut server = TestServer::new("127.0.0.1:0", r#"{|req| $req.proto}"#, false).await;

    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--http1.1")
        .arg(format!("{}/", server.address))
        .output()
        .await
        .expect("curl failed");

    assert!(output.status.success(), "curl failed: {output:?}");
    let body = String::from_utf8_lossy(&output.stdout);
    assert_eq!(body, "HTTP/1.1");

    server.send_sigterm();
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

/// Tests that the server supports HTTP/2 connections (h2c - cleartext)
#[tokio::test]
async fn test_http2_support() {
    let mut server = TestServer::new("127.0.0.1:0", r#"{|req| $req.proto}"#, false).await;

    // Use --http2-prior-knowledge for h2c (HTTP/2 without TLS)
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--http2-prior-knowledge")
        .arg(format!("{}/", server.address))
        .output()
        .await
        .expect("curl failed");

    assert!(output.status.success(), "curl failed: {output:?}");
    let body = String::from_utf8_lossy(&output.stdout);
    assert_eq!(body, "HTTP/2.0");

    server.send_sigterm();
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

/// Tests that HTTP/2 works over TLS (h2 via ALPN)
#[tokio::test]
async fn test_http2_tls_support() {
    let mut server = TestServer::new("127.0.0.1:0", r#"{|req| $req.proto}"#, true).await;

    // Extract port from address format "https://127.0.0.1:8080"
    let port = server.address.split(':').next_back().unwrap();

    // Use --http2 to prefer HTTP/2 via ALPN negotiation
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--http2")
        .arg("--cacert")
        .arg("tests/cert.pem")
        .arg("--resolve")
        .arg(format!("localhost:{port}:127.0.0.1"))
        .arg(format!("https://localhost:{port}/"))
        .output()
        .await
        .expect("curl failed");

    assert!(output.status.success(), "curl failed: {output:?}");
    let body = String::from_utf8_lossy(&output.stdout);
    assert_eq!(body, "HTTP/2.0");

    server.send_sigterm();
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

#[tokio::test]
async fn test_parse_error_ansi_formatting() {
    let output = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"))
        .arg("127.0.0.1:0")
        .arg("-c")
        .arg("{|req| use nonexistent oauth}")
        .output()
        .await
        .expect("Failed to execute http-nu");

    assert!(!output.status.success());

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Should NOT contain escaped ANSI sequences
    assert!(
        !stderr.contains(r"\u{1b}"),
        "stderr contains escaped ANSI codes: {stderr}"
    );

    // Should contain the error text
    assert!(
        stderr.contains("Parse error") || stderr.contains("ExportNotFound"),
        "stderr missing expected error text: {stderr}"
    );
}

#[tokio::test]
async fn test_sse_brotli_compression_streams_immediately() {
    // Test that SSE responses with brotli compression stream events immediately,
    // not buffered until the stream ends.
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            1..4 | each {|i|
                sleep 200ms
                {data: $"event-($i)"}
            } | to sse
        }"#,
        false,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Start curl with brotli compression, reading raw compressed bytes
    let start = std::time::Instant::now();
    let mut child = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-N") // --no-buffer, stream data as it arrives
        .arg("-H")
        .arg("Accept-Encoding: br")
        .arg(&server.address)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl");

    let stdout = child.stdout.take().unwrap();
    use tokio::io::AsyncReadExt;
    let mut reader = stdout;

    // Read first chunk - should arrive after ~200ms (first event), not ~800ms (all events)
    let mut first_chunk = vec![0u8; 64];
    let n = reader.read(&mut first_chunk).await.unwrap();
    let first_chunk_time = start.elapsed();

    assert!(n > 0, "Expected to receive data");

    // First chunk should arrive well before all events would complete (~800ms)
    // Give some margin for startup overhead, but it should be < 500ms
    assert!(
        first_chunk_time < std::time::Duration::from_millis(500),
        "First SSE chunk took {first_chunk_time:?}, expected < 500ms. SSE compression may be buffering instead of streaming.",
    );

    // Wait for the rest and verify total time is ~600ms (3 more events * 200ms)
    let mut remaining = Vec::new();
    reader.read_to_end(&mut remaining).await.unwrap();
    let total_time = start.elapsed();

    child.wait().await.unwrap();

    // Total time should be ~800ms (4 events * 200ms delay)
    assert!(
        total_time >= std::time::Duration::from_millis(700),
        "Total time {total_time:?} too short, expected ~800ms for streaming",
    );

    // Decompress and verify we got all events
    let all_compressed: Vec<u8> = first_chunk[..n]
        .iter()
        .chain(remaining.iter())
        .copied()
        .collect();
    let mut decompressed = Vec::new();
    brotli::BrotliDecompress(&mut &all_compressed[..], &mut decompressed)
        .expect("Failed to decompress brotli SSE data");

    let text = String::from_utf8(decompressed).expect("Invalid UTF-8");
    assert!(text.contains("data: event-1"), "Missing event-1");
    assert!(text.contains("data: event-2"), "Missing event-2");
    assert!(text.contains("data: event-3"), "Missing event-3");

    println!(
        "SSE brotli streaming verified: first chunk at {first_chunk_time:?}, total {total_time:?}"
    );
}

#[tokio::test]
async fn test_to_sse_command() {
    // Test that `to sse` properly formats records with id, event, data, retry fields
    // and auto-sets the correct headers
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            [
                {id: "1", event: "greeting", data: "hello"}
                {id: "2", event: "update", data: "world", retry: 5000}
                {data: {count: 42}}
            ] | to sse
        }"#,
        false,
    )
    .await;

    // Use curl with -i to get headers
    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg("-i")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    // Check headers
    assert!(
        response.contains("content-type: text/event-stream"),
        "Missing content-type header"
    );
    assert!(
        response.contains("cache-control: no-cache"),
        "Missing cache-control header"
    );
    assert!(
        response.contains("connection: keep-alive"),
        "Missing connection header"
    );

    // Check SSE event formatting
    assert!(response.contains("id: 1"), "Missing id: 1");
    assert!(
        response.contains("event: greeting"),
        "Missing event: greeting"
    );
    assert!(response.contains("data: hello"), "Missing data: hello");

    assert!(response.contains("id: 2"), "Missing id: 2");
    assert!(response.contains("event: update"), "Missing event: update");
    assert!(response.contains("data: world"), "Missing data: world");
    assert!(response.contains("retry: 5000"), "Missing retry: 5000");

    // Check JSON serialization of record data
    assert!(
        response.contains(r#"data: {"count":42}"#),
        "Missing JSON data"
    );
}

#[tokio::test]
async fn test_to_sse_ignores_null_fields() {
    // Test that `to sse` ignores null values for optional fields
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            [
                {event: "test", data: "hello", id: null, retry: null}
                {event: "with-id", data: "world", id: "123", retry: null}
                {event: "with-retry", data: "foo", id: null, retry: 5000}
            ] | to sse
        }"#,
        false,
    )
    .await;

    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    // First event: no id or retry lines
    assert!(response.contains("event: test"), "Missing event: test");
    assert!(response.contains("data: hello"), "Missing data: hello");

    // Second event: has id, no retry
    assert!(response.contains("id: 123"), "Missing id: 123");
    assert!(
        response.contains("event: with-id"),
        "Missing event: with-id"
    );

    // Third event: has retry, no id
    assert!(response.contains("retry: 5000"), "Missing retry: 5000");
    assert!(
        response.contains("event: with-retry"),
        "Missing event: with-retry"
    );

    // Should not contain empty id/retry lines or "null"
    assert!(!response.contains("id: \n"), "Should not contain empty id");
    assert!(
        !response.contains("retry: \n"),
        "Should not contain empty retry"
    );
    assert!(
        !response.contains("id: null"),
        "Should not contain id: null"
    );
    assert!(
        !response.contains("retry: null"),
        "Should not contain retry: null"
    );
}

#[tokio::test]
async fn test_to_sse_data_list() {
    // Test that `to sse` handles data as a list of items
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            [
                {event: "test", data: ["line1", "line2", "line3"]}
                {event: "embedded", data: ["first", "has\nnewline", "last"]}
                {event: "mixed", data: ["string", {num: 42}, "another"]}
            ] | to sse
        }"#,
        false,
    )
    .await;

    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    // List items become separate data lines
    assert!(response.contains("data: line1"), "Missing data: line1");
    assert!(response.contains("data: line2"), "Missing data: line2");
    assert!(response.contains("data: line3"), "Missing data: line3");

    // Embedded newlines get split into separate data lines
    assert!(response.contains("data: first"), "Missing data: first");
    assert!(response.contains("data: has"), "Missing data: has");
    assert!(response.contains("data: newline"), "Missing data: newline");
    assert!(response.contains("data: last"), "Missing data: last");

    // Non-string items get JSON serialized
    assert!(response.contains("data: string"), "Missing data: string");
    assert!(
        response.contains(r#"data: {"num":42}"#),
        "Missing JSON data in list"
    );
    assert!(response.contains("data: another"), "Missing data: another");
}

/// Tests that missing Host header returns 500 error
#[tokio::test]
async fn test_server_missing_host_header() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let mut server = TestServer::new(
        "127.0.0.1:0",
        "{|req| let host = $req.headers.host; $\"Host: ($host)\" }",
        false,
    )
    .await;

    // Use a raw TCP connection so the test doesn't depend on `nc`
    // Strip the http:// prefix from address for raw TCP connection
    let addr = server.address.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(addr).await.expect("connect to server");
    stream
        .write_all(b"GET / HTTP/1.0\r\n\r\n")
        .await
        .expect("send request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.expect("read response");
    let text = String::from_utf8_lossy(&buf);
    assert!(text.contains("500"), "expected 500 status, got: {text}");

    server.send_sigterm();
    let status = server.wait_for_exit().await;
    assert!(status.success());
}

/// Tests basic router exact path matching
#[tokio::test]
async fn test_router_exact_path() {
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            use http-nu/router *
            dispatch $req [
                (route {path: "/health"} {|req ctx| "OK"})
                (route {path: "/status"} {|req ctx| "RUNNING"})
                (route true {|req ctx| "NOT FOUND"})
            ]
        }"#,
        false,
    )
    .await;

    let output = server.curl("/health").await;
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "OK");

    let output = server.curl("/status").await;
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "RUNNING");

    let output = server.curl("/unknown").await;
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "NOT FOUND");
}

/// Tests router path parameter extraction
#[tokio::test]
async fn test_router_path_parameters() {
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            use http-nu/router *
            dispatch $req [
                (route {path-matches: "/users/:id"} {|req ctx| $"User: ($ctx.id)"})
                (route {path-matches: "/posts/:userId/:postId"} {|req ctx| $"Post ($ctx.postId) by user ($ctx.userId)"})
                (route true {|req ctx| "NOT FOUND"})
            ]
        }"#,
        false,
    )
    .await;

    let output = server.curl("/users/alice").await;
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "User: alice"
    );

    let output = server.curl("/posts/bob/123").await;
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Post 123 by user bob"
    );
}

/// Tests router method matching
#[tokio::test]
async fn test_router_method_matching() {
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            use http-nu/router *
            dispatch $req [
                (route {method: "GET", path: "/items"} {|req ctx| "LIST"})
                (route {method: "POST", path: "/items"} {|req ctx| "CREATE"})
                (route true {|req ctx| "NOT FOUND"})
            ]
        }"#,
        false,
    )
    .await;

    let output = server.curl("/items").await;
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "LIST");

    let output = tokio::process::Command::new("curl")
        .arg("-X")
        .arg("POST")
        .arg(format!("{}/items", server.address))
        .output()
        .await
        .expect("curl failed");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "CREATE");
}

/// Tests router header matching
#[tokio::test]
async fn test_router_header_matching() {
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            use http-nu/router *
            dispatch $req [
                (route {has-header: {accept: "application/json"}} {|req ctx| "JSON"})
                (route true {|req ctx| "OTHER"})
            ]
        }"#,
        false,
    )
    .await;

    let output = tokio::process::Command::new("curl")
        .arg("-H")
        .arg("Accept: application/json")
        .arg(format!("{}/", server.address))
        .output()
        .await
        .expect("curl failed");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "JSON");

    let output = tokio::process::Command::new("curl")
        .arg("-H")
        .arg("Accept: text/html")
        .arg(format!("{}/", server.address))
        .output()
        .await
        .expect("curl failed");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "OTHER");
}

/// Tests router combined conditions (method + path + headers)
#[tokio::test]
async fn test_router_combined_conditions() {
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            use http-nu/router *
            dispatch $req [
                (route {
                    method: "POST"
                    path-matches: "/api/:version/data"
                    has-header: {accept: "application/json"}
                } {|req ctx| $"API ($ctx.version) JSON"})
                (route true {|req ctx| "FALLBACK"})
            ]
        }"#,
        false,
    )
    .await;

    let output = tokio::process::Command::new("curl")
        .arg("-X")
        .arg("POST")
        .arg("-H")
        .arg("Accept: application/json")
        .arg(format!("{}/api/v1/data", server.address))
        .output()
        .await
        .expect("curl failed");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "API v1 JSON"
    );

    // Wrong method
    let output = tokio::process::Command::new("curl")
        .arg("-H")
        .arg("Accept: application/json")
        .arg(format!("{}/api/v1/data", server.address))
        .output()
        .await
        .expect("curl failed");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "FALLBACK");
}

/// Tests router 501 response when no routes match
#[tokio::test]
async fn test_router_no_match_501() {
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req|
            use http-nu/router *
            dispatch $req [
                (route {method: "POST", path: "/users"} {|req ctx| "CREATED"})
            ]
        }"#,
        false,
    )
    .await;

    let output = tokio::process::Command::new("curl")
        .arg("-i")
        .arg(format!("{}/unknown", server.address))
        .output()
        .await
        .expect("curl failed");
    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);
    assert!(response.contains("501 Not Implemented"));
    assert!(response.contains("No route configured"));
}

/// Tests that plugins can be loaded and their commands used
#[tokio::test]
async fn test_plugin_loading() {
    let plugin_path = workspace_bin("nu_plugin_test");
    let server = TestServer::new_with_plugins(
        "127.0.0.1:0",
        "{|req| test-plugin-cmd}",
        false,
        &[plugin_path],
    )
    .await;

    let output = server.curl("/").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "PLUGIN_WORKS");
}

/// Tests that plugin process is shared across requests (not spawned per-request).
/// The plugin reports its own process id, so every request must see the same
/// one. Checked directly rather than by timing, which flaked on CI runners.
#[tokio::test]
async fn test_plugin_process_shared_across_requests() {
    let plugin_path = workspace_bin("nu_plugin_test");
    let server = TestServer::new_with_plugins(
        "127.0.0.1:0",
        "{|req| test-plugin-pid | into string}",
        false,
        &[plugin_path],
    )
    .await;

    let mut pids = std::collections::HashSet::new();
    for _ in 0..10 {
        let output = server.curl("/").await;
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let pid: u32 = stdout.trim().parse().expect("plugin pid");
        pids.insert(pid);
    }

    assert_eq!(
        pids.len(),
        1,
        "requests saw plugin pids {pids:?}; the plugin should be shared, not spawned per-request"
    );
}

/// Tests that `plugin list --engine` is available to served scripts and reports
/// the running plugin's pid, matching the pid the plugin reports for itself.
#[tokio::test]
async fn test_plugin_list_engine() {
    let plugin_path = workspace_bin("nu_plugin_test");
    let server = TestServer::new_with_plugins(
        "127.0.0.1:0",
        r#"{|req|
            let own = test-plugin-pid
            let listed = plugin list --engine | where name == test | get pid.0
            {own: $own, listed: $listed, status: (plugin list --engine | get status.0)} | to json -r
        }"#,
        false,
        &[plugin_path],
    )
    .await;

    let output = server.curl("/").await;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("json response");
    assert_eq!(v["status"], "running");
    assert!(v["own"].as_i64().is_some(), "missing plugin pid: {v}");
    assert_eq!(v["own"], v["listed"]);
}

// ============================================================================
// Watch mode tests (-w/--watch)
// ============================================================================

/// Tests that -w/--watch flag is incompatible with -c/--commands flag
#[tokio::test]
async fn test_watch_flag_incompatible_with_commands() {
    let output = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"))
        .arg("127.0.0.1:0")
        .arg("-c")
        .arg("{|req| 'hello'}")
        .arg("-w")
        .output()
        .await
        .expect("Failed to execute http-nu");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cannot be used with") || stderr.contains("conflict"),
        "Expected error about -w and -c being incompatible, got: {stderr}"
    );
}

/// Tests that file watch mode reloads script when file changes
#[tokio::test]
async fn test_watch_file_reload_on_change() {
    let tmp = tempfile::tempdir().unwrap();
    let script_path = tmp.path().join("handler.nu");

    // Write initial script
    std::fs::write(&script_path, r#"{|req| "version1"}"#).unwrap();

    // Start server with --watch
    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("127.0.0.1:0")
        .arg(&script_path)
        .arg("-w");

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let mut addr_tx = Some(addr_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDOUT] {line}");
            if addr_tx.is_some() {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDERR] {line}");
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Failed to get address")
        .expect("Channel closed");

    // Verify initial response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "version1");

    // Trigger a spurious event, then write the actual change.
    // This tests trailing-edge debounce: the reload should wait for events to
    // settle and read the final content, not the content at the first event.
    let dummy_path = tmp.path().join("trigger.txt");
    std::fs::write(&dummy_path, "trigger").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    std::fs::write(&script_path, r#"{|req| "version2"}"#).unwrap();

    // Wait for debounced reload to complete
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify updated response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "version2");

    let _ = child.kill().await;
}

/// Tests that file watch mode reloads when a file in the script's directory changes
#[tokio::test]
async fn test_watch_directory_change_triggers_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let script_path = tmp.path().join("handler.nu");
    let include_path = tmp.path().join("helpers.nu");

    // Write initial files
    std::fs::write(&include_path, r#"def get-version [] { "v1" }"#).unwrap();
    std::fs::write(
        &script_path,
        format!(
            r#"source "{}"
{{|req| get-version}}"#,
            include_path.display()
        ),
    )
    .unwrap();

    // Start server with --watch
    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("127.0.0.1:0")
        .arg(&script_path)
        .arg("-w");

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let mut addr_tx = Some(addr_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDOUT] {line}");
            if addr_tx.is_some() {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDERR] {line}");
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Failed to get address")
        .expect("Channel closed");

    // Verify initial response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "v1");

    // Modify the included file (not the main script)
    std::fs::write(&include_path, r#"def get-version [] { "v2" }"#).unwrap();

    // Wait for file watcher to detect change and reload
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify updated response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "v2");

    let _ = child.kill().await;
}

/// Regression: with `--watch`, writes under the `--store` directory must NOT
/// trigger a reload, even when the store lives inside the watched (script's)
/// directory. Registering a service writes lifecycle frames into the store;
/// before `--store` was excluded from the recursive watch, that looped forever
/// (the reload re-registered the service, which wrote again, which reloaded).
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_watch_ignores_store_writes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let tmp = tempfile::tempdir().unwrap();
    let script_path = tmp.path().join("serve.nu");
    let store_path = tmp.path().join("store"); // store INSIDE the watched dir

    std::fs::write(&script_path, r#"{|req| "v1"}"#).unwrap();

    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("--store")
        .arg(&store_path)
        .arg("--services")
        .arg("127.0.0.1:0")
        .arg(&script_path)
        .arg("-w");

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    // Count `reloaded` lifecycle events off the jsonl log stream, and capture
    // the bound address from the `started` event.
    let reloads = Arc::new(AtomicUsize::new(0));
    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();
    let mut addr_tx = Some(addr_tx);
    let reloads_reader = reloads.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDOUT] {line}");
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                if json.get("message").and_then(|m| m.as_str()) == Some("reloaded") {
                    reloads_reader.fetch_add(1, Ordering::SeqCst);
                }
                if addr_tx.is_some() {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDERR] {line}");
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Failed to get address")
        .expect("Channel closed");

    // Sanity: initial handler is served.
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "v1");

    // Wait for the xs API socket so we can register a service against it.
    let sock_path = store_path.join("sock");
    timeout(std::time::Duration::from_secs(5), async {
        loop {
            if sock_path.exists() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("xs API socket was not created");

    // Let any startup churn settle, then baseline the reload count.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let baseline = reloads.load(Ordering::SeqCst);

    // Rok's exact repro: register a service. The dispatcher writes lifecycle
    // frames (create/active/fin) into the store, which sits under the watched
    // directory.
    let service = r#"{ run: {|| sleep 1sec; { hello: "world" } } }"#;
    let register = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-d")
        .arg(service)
        .arg("http://localhost/append/xs.service.air-quality.create")
        .output()
        .await
        .expect("Failed to register service");
    assert!(
        register.status.success(),
        "Service registration failed: {}",
        String::from_utf8_lossy(&register.stderr)
    );

    // Give the service time to register, activate, and finish -- all of which
    // write frames into the store. None of it should reload the handler.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let after_register = reloads.load(Ordering::SeqCst);
    assert_eq!(
        after_register,
        baseline,
        "store writes triggered {} reload(s); --store must be excluded from the watch",
        after_register - baseline
    );

    // Positive control: a real script edit must still reload. This proves the
    // watcher is alive and we only filtered the store path, not watching itself.
    std::fs::write(&script_path, r#"{|req| "v2"}"#).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;

    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "v2");
    assert!(
        reloads.load(Ordering::SeqCst) > after_register,
        "script edit did not trigger a reload"
    );

    let _ = child.kill().await;
}

/// Tests that stdin mode works without -w (one-shot read)
#[tokio::test]
async fn test_stdin_one_shot() {
    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("127.0.0.1:0")
        .arg("-");

    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu");

    // Write script to stdin and close it
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(br#"{|req| "one-shot"}"#).await.unwrap();
    drop(stdin); // Close stdin to signal EOF

    let stdout = child.stdout.take().unwrap();
    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let mut addr_tx = Some(addr_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if addr_tx.is_some() {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Server didn't start")
        .expect("Channel closed");

    // Verify response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "one-shot");

    let _ = child.kill().await;
}

/// Tests dynamic script reload via stdin (null-terminated protocol)
#[tokio::test]
async fn test_watch_stdin_dynamic_reload() {
    // Spawn server process - it will wait for a valid script
    let (child, mut stdin, addr_rx) = TestServerWithStdin::spawn("127.0.0.1:0", false);

    // Helper to write a script to stdin
    async fn write_script(stdin: &mut ChildStdin, script: &str) {
        stdin.write_all(script.as_bytes()).await.unwrap();
        stdin.write_all(b"\0").await.unwrap();
        stdin.flush().await.unwrap();
        // Give tokio a chance to actually send the data to the child process
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // 1. Send bad script (actual parse error) - server should reject it and keep waiting
    write_script(&mut stdin, "{|req| { unclosed").await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // 2. Send good script "1" - server should start
    write_script(&mut stdin, r#"{|req| "1"}"#).await;

    // Wait for server to start
    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Server didn't start")
        .expect("Channel closed");

    let mut server = TestServerWithStdin {
        child,
        address,
        stdin: Some(stdin),
    };

    // 3. Curl should return "1"
    assert_eq!(server.curl_get().await, "1");

    // 4. Send bad script (different parse error) - server should reject and keep "1"
    server.write_script("{|req| ] unbalanced").await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // 5. Curl should still return "1"
    assert_eq!(server.curl_get().await, "1");

    // 6. Send good script "2"
    server.write_script(r#"{|req| "2"}"#).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // 7. Curl should return "2"
    assert_eq!(server.curl_get().await, "2");

    // 8. Send script "3" without null terminator, then close stdin
    // The script should be processed when stdin closes (EOF acts as terminator)
    {
        let stdin = server.stdin.as_mut().unwrap();
        stdin.write_all(br#"{|req| "3"}"#).await.unwrap();
        stdin.flush().await.unwrap();
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    server.close_stdin().await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // 9. Curl should return "3" (script was processed on stdin close)
    assert_eq!(server.curl_get().await, "3");
}

// ============================================================================
// Store integration tests (cross.stream)
// ============================================================================

/// Tests that .cat -f streams frames appended via .append
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_store_cat_follow_receives_appended_frames() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    // Server with two endpoints:
    // GET /stream - streams frames from topic "ping" as JSONL
    // POST /append - appends a frame to topic "ping"
    let server = TestServer::new_with_store(
        "127.0.0.1:0",
        r#"{|req|
            if $req.method == "GET" and $req.path == "/stream" {
                .cat -f -n -T ping | each {|frame| $frame | to json -r | $"($in)\n" }
            } else if $req.method == "POST" and $req.path == "/append" {
                $in | .append ping --meta {source: "test"}
                "ok"
            } else {
                "not found" | metadata set { merge {'http.response': {status: 404}}}
            }
        }"#,
        &store_path,
    )
    .await;

    // Start long-poll connection to /stream
    let stream_url = format!("{}/stream", server.address);
    let mut stream_child = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-N") // no buffering
        .arg(&stream_url)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl for stream");

    let stream_stdout = stream_child.stdout.take().unwrap();
    let mut stream_reader = BufReader::new(stream_stdout).lines();

    // Give the stream connection time to establish
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Append a frame via POST /append
    let append_output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("hello world")
        .arg(format!("{}/append", server.address))
        .output()
        .await
        .expect("Failed to execute append curl");

    assert!(append_output.status.success());
    assert_eq!(String::from_utf8_lossy(&append_output.stdout).trim(), "ok");

    // Read the streamed frame from the long-poll connection
    let frame_line = timeout(std::time::Duration::from_secs(5), stream_reader.next_line())
        .await
        .expect("Timed out waiting for streamed frame")
        .expect("Failed to read line")
        .expect("Stream ended unexpectedly");

    // Parse the JSONL and verify it's our frame
    let frame: serde_json::Value =
        serde_json::from_str(&frame_line).expect("Failed to parse frame JSON");

    assert_eq!(frame["topic"], "ping", "Frame should have topic 'ping'");
    assert_eq!(
        frame["meta"]["source"], "test",
        "Frame should have meta.source 'test'"
    );
    assert!(frame["hash"].is_string(), "Frame should have a hash");

    // Clean up
    let _ = stream_child.kill().await;
}

/// Regression: a script whose top level reads the store is evaluated from
/// async context at load. xs's `.cat` / `.last` park the calling thread, which
/// panicked the server on a tokio worker before loads moved off the runtime.
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_store_read_at_script_top_level() {
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    let server = TestServer::new_with_store(
        "127.0.0.1:0",
        r#"
        let n = .cat -T ping | length
        let last = .last ping
        {|req| $"cat=($n) last=($last == null)" }
        "#,
        &store_path,
    )
    .await;

    let output = server.curl("/").await;
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "cat=0 last=true");
}

/// Tests that --services enables xs handlers
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_services_flag_enables_handlers() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    // Start server with --store and --services
    let server =
        TestServer::new_with_store_and_services("127.0.0.1:0", r#"{|req| "ok"}"#, &store_path)
            .await;

    // Give services time to start
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let sock_path = store_path.join("sock");

    // Wait for the socket to be created
    let sock_ready = timeout(std::time::Duration::from_secs(5), async {
        loop {
            if sock_path.exists() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        sock_ready.is_ok(),
        "Socket was not created at {sock_path:?}"
    );

    // Start a streaming reader via the xs API socket
    let mut stream_child = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-N") // no buffering
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("http://localhost/?follow=true")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl for stream");

    let stream_stdout = stream_child.stdout.take().unwrap();
    let mut stream_reader = BufReader::new(stream_stdout).lines();

    // Give the stream connection time to establish
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // Register a simple echo handler via the xs API socket
    let handler_script = r#"{run: {|frame, state| $frame.topic | .append echo.out}}"#;
    let register_output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-d")
        .arg(handler_script)
        .arg("http://localhost/append/xs.actor.echo.create")
        .output()
        .await
        .expect("Failed to register handler");

    assert!(
        register_output.status.success(),
        "Handler registration failed: {}",
        String::from_utf8_lossy(&register_output.stderr)
    );

    // Wait for handler to become active by reading streamed frames
    let active_frame = timeout(std::time::Duration::from_secs(5), async {
        loop {
            let line = stream_reader
                .next_line()
                .await
                .expect("Failed to read line")
                .expect("Stream ended unexpectedly");
            eprintln!("[TEST] Received frame: {line}");
            let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
            let topic = frame["topic"].as_str().unwrap();
            if topic == "xs.actor.echo.active" || topic == "xs.actor.echo.invalid" {
                return frame;
            }
        }
    })
    .await
    .expect("Handler did not become active or fail");

    assert_eq!(
        active_frame["topic"], "xs.actor.echo.active",
        "Handler failed to activate"
    );

    // Trigger the handler via the xs API socket
    let trigger_output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("http://localhost/append/test.trigger")
        .output()
        .await
        .expect("Failed to trigger handler");

    assert!(
        trigger_output.status.success(),
        "Trigger failed: {}",
        String::from_utf8_lossy(&trigger_output.stderr)
    );

    // Wait for the handler output
    let output_frame = timeout(std::time::Duration::from_secs(5), async {
        loop {
            let line = stream_reader.next_line().await.unwrap().unwrap();
            let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
            if frame["topic"] == "echo.out" {
                return frame;
            }
        }
    })
    .await
    .expect("Handler did not produce output");

    assert_eq!(output_frame["topic"], "echo.out");

    // Verify the handler echoed the trigger topic by fetching CAS content
    let hash = output_frame["hash"].as_str().unwrap();
    let cas_output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg(format!("http://localhost/cas/{hash}"))
        .output()
        .await
        .expect("Failed to fetch CAS content");

    assert_eq!(String::from_utf8_lossy(&cas_output.stdout), "test.trigger");

    // Clean up
    let _ = stream_child.kill().await;
    drop(server);
}

#[tokio::test]
async fn test_record_json_content_type() {
    let server = TestServer::new("127.0.0.1:0", "{|req| {foo: 1, bar: 'hello'}}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg("-i")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    assert!(
        response.contains("content-type: application/json"),
        "Expected application/json content-type, got: {response}"
    );
    assert!(
        response.contains(r#""foo":1"#) || response.contains(r#""foo": 1"#),
        "Expected JSON body with foo:1"
    );
}

#[tokio::test]
async fn test_list_of_records_json_content_type() {
    // Lists serialize as JSON arrays (streams serialize as JSONL)
    let server = TestServer::new("127.0.0.1:0", "{|req| [{a: 1}, {b: 2}, {c: 3}]}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg("-i")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    assert!(
        response.contains("content-type: application/json"),
        "Expected application/json content-type, got: {response}"
    );

    // Check JSON array format
    assert!(
        response.contains(r#"[{"a":1},{"b":2},{"c":3}]"#),
        "Expected JSON array, got: {response}"
    );
}

#[tokio::test]
async fn test_html_record_not_jsonl() {
    // Records with __html should get text/html, not JSON
    let server = TestServer::new(
        "127.0.0.1:0",
        r#"{|req| {__html: "<h1>Hello</h1>"}}"#,
        false,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg("-i")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    assert!(
        response.contains("content-type: text/html"),
        "Expected text/html content-type for __html record, got: {response}"
    );
    assert!(response.contains("<h1>Hello</h1>"), "Expected HTML body");
}

#[tokio::test]
async fn test_binary_octet_stream_content_type() {
    let server = TestServer::new("127.0.0.1:0", "{|req| 0x[deadbeef]}", false).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg("-i")
        .arg(&server.address)
        .output()
        .expect("curl failed");

    assert!(output.status.success());
    let response = String::from_utf8_lossy(&output.stdout);

    assert!(
        response.contains("content-type: application/octet-stream"),
        "Expected application/octet-stream content-type for binary, got: {response}"
    );
}

#[tokio::test]
async fn test_sse_cancelled_on_hot_reload() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    // Spawn server with an SSE endpoint that streams indefinitely
    let (mut child, mut stdin, addr_rx) = TestServerWithStdin::spawn("127.0.0.1:0", false);

    // Send initial SSE script - stream many events slowly
    let sse_script = r#"{|req|
        1..100 | each {|i|
            sleep 100ms
            {data: $"event-($i)"}
        } | to sse
    }"#;
    stdin.write_all(sse_script.as_bytes()).await.unwrap();
    stdin.write_all(b"\0").await.unwrap();
    stdin.flush().await.unwrap();

    // Wait for server to start
    let address = tokio::time::timeout(START_WAIT, addr_rx)
        .await
        .expect("Server didn't start")
        .expect("Channel closed");

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Start curl to SSE endpoint
    let mut sse_child = tokio::process::Command::new("curl")
        .arg("-sN")
        .arg(&address)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl");

    let stdout = sse_child.stdout.take().expect("Failed to get stdout");
    let mut reader = BufReader::new(stdout).lines();

    // Read a few events to confirm SSE is working
    let mut events_received = 0;
    for _ in 0..3 {
        if let Ok(Ok(Some(line))) =
            tokio::time::timeout(std::time::Duration::from_secs(2), reader.next_line()).await
        {
            if line.starts_with("data:") {
                events_received += 1;
            }
        }
    }
    assert!(
        events_received >= 1,
        "Should have received at least one SSE event before reload"
    );

    // Trigger hot reload with a different script
    let new_script = r#"{|req| "reloaded"}"#;
    stdin.write_all(new_script.as_bytes()).await.unwrap();
    stdin.write_all(b"\0").await.unwrap();
    stdin.flush().await.unwrap();

    // Wait for reload to process
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // After reload, the SSE stream should be cancelled.
    // With HTTP keep-alive, curl won't exit on its own, but no more events should arrive.
    // Try to read another event - it should timeout (stream cancelled) or return None.
    let more_events =
        tokio::time::timeout(std::time::Duration::from_millis(500), reader.next_line()).await;

    // Either timeout (stream stalled) or None (stream ended) is acceptable
    let stream_stopped = match more_events {
        Err(_) => true,                                   // Timeout - no more data
        Ok(Ok(None)) => true,                             // Stream ended
        Ok(Ok(Some(line))) => !line.starts_with("data:"), // Got something but not an event
        Ok(Err(_)) => true,                               // Read error
    };
    assert!(stream_stopped, "SSE stream should stop after reload");

    // Kill the curl process since it won't exit with keep-alive
    sse_child.kill().await.ok();

    // Verify the new handler works
    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg(&address)
        .output()
        .expect("curl failed");

    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "reloaded",
        "New handler should be active after reload"
    );

    // Cleanup - kill the server
    child.kill().await.ok();
}

#[tokio::test]
async fn test_sse_cancelled_on_hot_reload_with_brotli() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Spawn server with an SSE endpoint that streams indefinitely
    let (mut child, mut stdin, addr_rx) = TestServerWithStdin::spawn("127.0.0.1:0", false);

    // Send initial SSE script
    let sse_script = r#"{|req|
        1..100 | each {|i|
            sleep 100ms
            {data: $"event-($i)"}
        } | to sse
    }"#;
    stdin.write_all(sse_script.as_bytes()).await.unwrap();
    stdin.write_all(b"\0").await.unwrap();
    stdin.flush().await.unwrap();

    let address = tokio::time::timeout(START_WAIT, addr_rx)
        .await
        .expect("Server didn't start")
        .expect("Channel closed");

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Start curl with brotli compression
    let mut sse_child = tokio::process::Command::new("curl")
        .arg("-sN")
        .arg("-H")
        .arg("Accept-Encoding: br")
        .arg(&address)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start curl");

    let stdout = sse_child.stdout.take().expect("Failed to get stdout");
    let mut reader = stdout;

    // Read some data to confirm SSE is streaming
    let mut buf = vec![0u8; 256];
    let n = tokio::time::timeout(std::time::Duration::from_secs(2), reader.read(&mut buf))
        .await
        .expect("Timeout reading initial SSE data")
        .expect("Read error");
    assert!(n > 0, "Should have received SSE data");

    // Trigger hot reload
    let new_script = r#"{|req| "reloaded"}"#;
    stdin.write_all(new_script.as_bytes()).await.unwrap();
    stdin.write_all(b"\0").await.unwrap();
    stdin.flush().await.unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // After reload, the compressed SSE stream should end.
    // Drain remaining data (brotli FINISH frame) and check for EOF.
    let stream_ended = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match reader.read(&mut buf).await {
                Ok(0) => return true,  // EOF - stream ended
                Ok(_) => continue,     // Drain remaining data (e.g. brotli FINISH frame)
                Err(_) => return true, // Read error
            }
        }
    })
    .await;

    assert!(
        matches!(stream_ended, Ok(true)),
        "Compressed SSE stream should stop after reload"
    );

    sse_child.kill().await.ok();

    // Verify the new handler works
    let output = std::process::Command::new("curl")
        .arg("-s")
        .arg(&address)
        .output()
        .expect("curl failed");

    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "reloaded",
        "New handler should be active after reload"
    );

    child.kill().await.ok();
}

/// Tests that --topic with -w loads a handler from the store, serves a placeholder
/// when the topic is empty, reloads when the topic is appended, and reloads again
/// when the topic is updated.
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_watch_topic_reload_on_append() {
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    // Start server with --store, --topic, and -w (no script file)
    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("--store")
        .arg(&store_path)
        .arg("--topic")
        .arg("serve.nu")
        .arg("-w")
        .arg("127.0.0.1:0");

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let mut addr_tx = Some(addr_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDOUT] {line}");
            if addr_tx.is_some() {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDERR] {line}");
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Failed to get address")
        .expect("Channel closed");

    // Verify placeholder response (503) when topic is empty
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-o")
        .arg("/dev/null")
        .arg("-w")
        .arg("%{http_code}")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "503",
        "Empty topic should serve placeholder with 503"
    );

    // Append a handler closure via the xs API socket
    let sock_path = store_path.join("sock");
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg(r#"{|req| "version1"}"#)
        .arg("http://localhost/append/serve.nu")
        .output()
        .await
        .expect("curl append failed");
    assert!(
        output.status.success(),
        "append should succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Wait for reload
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify updated response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "version1",
        "Should serve handler from topic"
    );

    // Update the topic with a new closure
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg(r#"{|req| "version2"}"#)
        .arg("http://localhost/append/serve.nu")
        .output()
        .await
        .expect("curl append failed");
    assert!(output.status.success(), "second append should succeed");

    // Wait for reload
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify re-reloaded response
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "version2",
        "Should serve updated handler after topic update"
    );

    let _ = child.kill().await;
}

/// Tests that --topic hot reload picks up VFS module changes from the stream.
///
/// Registers a module, serves a topic that uses it, then updates the module
/// and re-appends the topic. After hot reload the endpoint should reflect the
/// updated module.
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_watch_topic_reload_picks_up_module_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    // Start server with --store, --topic, and -w
    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("--store")
        .arg(&store_path)
        .arg("--topic")
        .arg("serve.nu")
        .arg("-w")
        .arg("127.0.0.1:0");

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

    let mut addr_tx = Some(addr_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDOUT] {line}");
            if addr_tx.is_some() {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDERR] {line}");
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Failed to get address")
        .expect("Channel closed");

    let sock_path = store_path.join("sock");

    // Append a VFS module `greeter` (topic `xs.module.greeter`) that returns "foo"
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg(r#"export def hello [] { "foo" }"#)
        .arg("http://localhost/append/xs.module.greeter")
        .output()
        .await
        .expect("curl append module failed");
    assert!(output.status.success(), "append module should succeed");

    // Append serve topic that uses the module
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("{|req| use greeter; greeter hello}")
        .arg("http://localhost/append/serve.nu")
        .output()
        .await
        .expect("curl append topic failed");
    assert!(output.status.success(), "append topic should succeed");

    // Wait for reload
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify endpoint returns "foo"
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "foo",
        "Should return foo from greeter module"
    );

    // Append updated module that returns "bar"
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg(r#"export def hello [] { "bar" }"#)
        .arg("http://localhost/append/xs.module.greeter")
        .output()
        .await
        .expect("curl append updated module failed");
    assert!(
        output.status.success(),
        "append updated module should succeed"
    );

    // Append new serve topic to trigger hot reload
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("{|req| use greeter; greeter hello}")
        .arg("http://localhost/append/serve.nu")
        .output()
        .await
        .expect("curl append updated topic failed");
    assert!(
        output.status.success(),
        "append updated topic should succeed"
    );

    // Wait for reload
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Verify endpoint returns "bar" (picks up updated module)
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{address}/"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "bar",
        "Should return bar from updated greeter module after hot reload"
    );

    let _ = child.kill().await;
}

/// Tests that .mj --topic resolves templates from store topics, including
/// {% include %} and {% extends %} references to other topics.
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_mj_topic_resolves_templates_from_store() {
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    // The handler uses --topic to load the main template from the store.
    // The "page" topic will {% include "header" %} and {% extends "layout" %}.
    let server = TestServer::new_with_store(
        "127.0.0.1:0",
        r#"{|req|
            if $req.path == "/include" {
                {name: "world"} | .mj --topic page.include
            } else if $req.path == "/extends" {
                {title: "Home"} | .mj --topic page.extends
            } else {
                "not found"
            }
        }"#,
        &store_path,
    )
    .await;

    // Wait for store API socket
    let sock_path = store_path.join("sock");
    for _ in 0..20 {
        if sock_path.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // Append supporting templates to store
    let append = |topic: &str, content: &str| {
        let sock = sock_path.clone();
        let topic = topic.to_string();
        let content = content.to_string();
        async move {
            let output = tokio::process::Command::new("curl")
                .arg("-s")
                .arg("--unix-socket")
                .arg(&sock)
                .arg("-X")
                .arg("POST")
                .arg("-d")
                .arg(&content)
                .arg(format!("http://localhost/append/{topic}"))
                .output()
                .await
                .expect("curl append failed");
            assert!(
                output.status.success(),
                "append {topic} should succeed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    };

    append("header", "<h1>Header</h1>\n").await;
    append("layout", "LAYOUT[{% block body %}{% endblock %}]LAYOUT").await;
    append(
        "page.include",
        r#"{% include "header" %}Hello, {{ name }}!"#,
    )
    .await;
    append(
        "page.extends",
        r#"{% extends "layout" %}{% block body %}page content{% endblock %}"#,
    )
    .await;

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Test {% include %} resolves from store
    let output = server.curl("/include").await;
    let body = String::from_utf8_lossy(&output.stdout);
    assert!(
        body.contains("<h1>Header</h1>"),
        "should include header from store, got: {body}"
    );
    assert!(
        body.contains("Hello, world!"),
        "should render template content, got: {body}"
    );

    // Test {% extends %} resolves from store
    let output = server.curl("/extends").await;
    let body = String::from_utf8_lossy(&output.stdout);
    assert!(
        body.contains("LAYOUT[page content]LAYOUT"),
        "should extend layout from store, got: {body}"
    );
}

/// Tests that .mj compile --topic + .mj render works end-to-end.
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_mj_compile_topic_and_render() {
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    let server = TestServer::new_with_store(
        "127.0.0.1:0",
        r#"{|req|
            let t = .mj compile --topic page
            {name: "world"} | .mj render $t
        }"#,
        &store_path,
    )
    .await;

    let sock_path = store_path.join("sock");
    for _ in 0..20 {
        if sock_path.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // Append template to store
    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("--unix-socket")
        .arg(&sock_path)
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("Hello, {{ name }}!")
        .arg("http://localhost/append/page")
        .output()
        .await
        .expect("curl append failed");
    assert!(output.status.success());

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let output = server.curl("/").await;
    let body = String::from_utf8_lossy(&output.stdout);
    assert_eq!(body.trim(), "Hello, world!");
}

/// Tests that .mj --topic with a missing topic returns an error, not a crash.
#[cfg(feature = "cross-stream")]
#[tokio::test]
async fn test_mj_topic_missing_returns_error() {
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path().join("store");

    let server = TestServer::new_with_store(
        "127.0.0.1:0",
        r#"{|req|
            {} | .mj --topic nonexistent
        }"#,
        &store_path,
    )
    .await;

    // Wait for store API socket
    let sock_path = store_path.join("sock");
    for _ in 0..20 {
        if sock_path.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let output = server.curl("/").await;
    let body = String::from_utf8_lossy(&output.stdout);
    // Server should return 500 with error, not crash
    assert!(
        body.contains("Topic not found") || body.contains("error"),
        "should report topic not found, got: {body}"
    );
}

/// When the initial script fails (e.g. .mj compile with a missing file) in watch mode,
/// the server should still respond to Ctrl+C (SIGINT) and exit.
#[tokio::test]
async fn test_watch_script_error_ctrl_c_exits() {
    let tmp = tempfile::tempdir().unwrap();
    let script_path = tmp.path().join("handler.nu");

    // Script that fails: .mj compile references a nonexistent file
    std::fs::write(
        &script_path,
        r#"let page = .mj compile "nonexistent/template.html"
{|req| "hello"}"#,
    )
    .unwrap();

    let mut child = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"))
        .arg("--log-format")
        .arg("jsonl")
        .arg("127.0.0.1:0")
        .arg(&script_path)
        .arg("-w")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    // Wait for the error to appear on stdout (jsonl log format)
    let (err_tx, err_rx) = tokio::sync::oneshot::channel();
    let mut err_tx = Some(err_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDOUT] {line}");
            if err_tx.is_some() && line.contains("Failed to read template file") {
                if let Some(tx) = err_tx.take() {
                    let _ = tx.send(());
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            eprintln!("[HTTP-NU STDERR] {line}");
        }
    });

    // Wait for the error message (the script should fail quickly)
    timeout(std::time::Duration::from_secs(5), err_rx)
        .await
        .expect("Timed out waiting for script error")
        .expect("Channel closed");

    // Send SIGINT
    #[cfg(unix)]
    {
        use nix::sys::signal::{kill, Signal};
        use nix::unistd::Pid;
        let pid = Pid::from_raw(child.id().expect("child id") as i32);
        kill(pid, Signal::SIGINT).expect("failed to send SIGINT");
    }
    #[cfg(not(unix))]
    {
        let _ = child.start_kill();
    }

    // The server should exit within a reasonable time
    let status = timeout(std::time::Duration::from_secs(3), child.wait())
        .await
        .expect(
            "server did not exit after SIGINT - Ctrl+C is broken when script fails in watch mode",
        )
        .expect("failed waiting for child");

    // We don't care about the exact exit code, just that it exited
    eprintln!("Server exited with status: {status}");
}

#[tokio::test]
async fn test_bus_pub_sub_roundtrip() {
    // Server: POST /pub publishes the body to topic "tab-abc.compose.close".
    // GET /sub subscribes (with a glob), takes one event, returns its topic.
    let closure = r#"{|req|
        if $req.path == "/pub" {
            $in | .bus pub "tab-abc.compose.close"
            ""
        } else if $req.path == "/sub" {
            .bus sub "tab-abc.*" | take 1 | first | get topic
        } else { "?" }
    }"#;
    let server = TestServer::new("127.0.0.1:0", closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    // Spawn the subscriber first; it blocks until an event arrives.
    let sub_url = format!("{}/sub", server.address);
    let sub_handle = tokio::spawn(async move {
        let out = tokio::process::Command::new("curl")
            .arg("-s")
            .arg(&sub_url)
            .output()
            .await
            .expect("curl /sub");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    });

    // Give the subscriber time to actually attach.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Publish an event.
    let pub_url = format!("{}/pub", server.address);
    let pub_out = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("hello")
        .arg(&pub_url)
        .output()
        .await
        .expect("curl /pub");
    assert!(pub_out.status.success(), "publish failed");

    // The subscriber should now receive and the response should be the topic.
    let topic = tokio::time::timeout(std::time::Duration::from_secs(5), sub_handle)
        .await
        .expect("sub timed out")
        .expect("sub task panicked");
    assert_eq!(topic, "tab-abc.compose.close");
}

#[tokio::test]
async fn test_bus_interleaves_with_xs_cat_follow() {
    // Confirms a single subscriber pipeline can `interleave` ephemeral .bus
    // events with durable .cat --follow events, so users can see one merged
    // stream of UI pings + DB facts.
    let tmp = tempfile::tempdir().unwrap();
    let store_path = tmp.path();

    let closure = r#"{|req|
        if $req.path == "/pub" {
            $in | .bus pub "tab-abc.compose.close"
            ""
        } else if $req.path == "/append" {
            $in | .append clip.add
            ""
        } else if $req.path == "/sub" {
            null | interleave { .bus sub "tab-abc.*" | each {|e| {origin: "bus", topic: $e.topic} } } { .cat --follow --new | each {|f| {origin: "xs", topic: $f.topic} } } | take 2 | sort-by origin | to json -r
        } else { "?" }
    }"#;
    let server = TestServer::new_with_store("127.0.0.1:0", closure, store_path).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let sub_url = format!("{}/sub", server.address);
    let sub_handle = tokio::spawn(async move {
        let out = tokio::process::Command::new("curl")
            .arg("-s")
            .arg(&sub_url)
            .output()
            .await
            .expect("curl /sub");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    });

    // Give both subscribers time to attach.
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;

    // Fire one of each.
    let _ = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("ping")
        .arg(format!("{}/pub", server.address))
        .output()
        .await
        .expect("curl /pub");

    let _ = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("clip body")
        .arg(format!("{}/append", server.address))
        .output()
        .await
        .expect("curl /append");

    let body = tokio::time::timeout(std::time::Duration::from_secs(5), sub_handle)
        .await
        .expect("sub timed out")
        .expect("sub task panicked");

    // Two events, sorted by origin: bus first, xs second.
    let parsed: serde_json::Value = serde_json::from_str(&body).expect("parse json");
    let arr = parsed.as_array().expect("array");
    assert_eq!(arr.len(), 2, "expected 2 events, got {body}");
    assert_eq!(arr[0]["origin"], "bus");
    assert_eq!(arr[0]["topic"], "tab-abc.compose.close");
    assert_eq!(arr[1]["origin"], "xs");
    assert_eq!(arr[1]["topic"], "clip.add");
}

#[tokio::test]
async fn test_bus_sub_glob_filters_unmatching() {
    // Subscriber asks for "tab-abc.*"; publisher emits one matching and one
    // non-matching event. The subscriber should yield only the matching one.
    let closure = r#"{|req|
        if $req.path == "/pub-other" {
            $in | .bus pub "tab-xyz.compose.close"
            ""
        } else if $req.path == "/pub-match" {
            $in | .bus pub "tab-abc.compose.close"
            ""
        } else if $req.path == "/sub" {
            .bus sub "tab-abc.*" | take 1 | first | get topic
        } else { "?" }
    }"#;
    let server = TestServer::new("127.0.0.1:0", closure, false).await;
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let sub_url = format!("{}/sub", server.address);
    let sub_handle = tokio::spawn(async move {
        let out = tokio::process::Command::new("curl")
            .arg("-s")
            .arg(&sub_url)
            .output()
            .await
            .expect("curl /sub");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Non-matching publish first; subscriber should ignore it.
    let _ = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("ignored")
        .arg(format!("{}/pub-other", server.address))
        .output()
        .await
        .expect("curl /pub-other");

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Matching publish.
    let _ = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-X")
        .arg("POST")
        .arg("-d")
        .arg("matched")
        .arg(format!("{}/pub-match", server.address))
        .output()
        .await
        .expect("curl /pub-match");

    let topic = tokio::time::timeout(std::time::Duration::from_secs(5), sub_handle)
        .await
        .expect("sub timed out")
        .expect("sub task panicked");
    assert_eq!(topic, "tab-abc.compose.close");
}

/// Threads in a process, from /proc (Linux only).
#[cfg(target_os = "linux")]
fn thread_count(pid: u32) -> usize {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .expect("read /proc status")
        .lines()
        .find_map(|l| l.strip_prefix("Threads:"))
        .and_then(|n| n.trim().parse().ok())
        .expect("Threads: line")
}

/// Opens ten streams that each hang up after 1s, then checks the server's
/// thread count is back near its baseline. Nothing is published or appended
/// here, so any thread a disconnected stream left behind would still be
/// counted at the end.
#[cfg(target_os = "linux")]
async fn assert_streams_released_on_disconnect(server: &TestServer, what: &str) {
    let pid = server.child.id().expect("server pid");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // warm up: one stream in and out, so the baseline includes whatever a
    // request needs regardless of this bug
    let url = server.address.clone();
    // Each client hangs up after 1s. A live stream sends nothing, so curl
    // must end on its own timeout (exit 28): a stream that errored or ended
    // early would pass the thread count without testing anything.
    let open = |n: usize| {
        let url = url.clone();
        async move {
            let mut clients = Vec::new();
            for _ in 0..n {
                clients.push(
                    tokio::process::Command::new("curl")
                        .args(["-sN", "--max-time", "1", &url])
                        .output(),
                );
            }
            for out in futures_util::future::join_all(clients).await {
                let out = out.expect("curl");
                assert_eq!(
                    out.status.code(),
                    Some(28),
                    "{what} was not live for the whole second: {}",
                    String::from_utf8_lossy(&out.stdout)
                );
            }
        }
    };
    open(1).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let before = thread_count(pid);

    open(10).await; // ten streams, each dropped after 1s
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let after = thread_count(pid);

    assert!(
        after <= before + 2,
        "threads {before} -> {after} after 10 {what} streams disconnected: they are leaking"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_bus_sub_released_when_client_disconnects() {
    // A subscriber whose client has gone must not linger until the next
    // matching publish.
    let closure =
        r#"{|req| .bus sub "nobody.publishes.*" | each {|e| {data: $e.topic} } | to sse }"#;
    let server = TestServer::new("127.0.0.1:0", closure, false).await;
    assert_streams_released_on_disconnect(&server, ".bus sub").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_cat_follow_released_when_client_disconnects() {
    // A follower whose client has gone must not park until the next frame on
    // its topic (cablehead/xs#164, fixed in cross-stream 0.14.1).
    let tmp = tempfile::tempdir().unwrap();
    let closure = r#"{|req|
        .cat --follow -T "nobody.appends" | each {|f| {data: $f.topic} } | to sse
    }"#;
    let server =
        TestServer::new_with_store("127.0.0.1:0", closure, &tmp.path().join("store")).await;
    assert_streams_released_on_disconnect(&server, ".cat --follow").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_last_follow_released_when_client_disconnects() {
    // `.last --follow` has the same follow loop as `.cat --follow`.
    let tmp = tempfile::tempdir().unwrap();
    let closure = r#"{|req|
        .last "nobody.appends" --follow | each {|f| {data: $f.topic} } | to sse
    }"#;
    let server =
        TestServer::new_with_store("127.0.0.1:0", closure, &tmp.path().join("store")).await;
    assert_streams_released_on_disconnect(&server, ".last --follow").await;
}

#[tokio::test]
async fn test_request_killed_when_client_hangs_up_before_response() {
    // The client leaves while the closure is still running and nothing has
    // been written: the request must be killed, not run on to completion.
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("marker");
    let closure = format!(
        r#"{{|req| sleep 2sec; "ran" | save -f '{}'; "done" }}"#,
        marker.display()
    );
    let server = TestServer::new("127.0.0.1:0", &closure, false).await;

    let out = tokio::process::Command::new("curl")
        .args(["-s", "--max-time", "0.5", &server.address])
        .output()
        .await
        .expect("curl");
    assert_eq!(out.status.code(), Some(28), "curl should time out");

    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert!(
        !marker.exists(),
        "the closure ran to completion after its client hung up"
    );
}

#[tokio::test]
async fn test_finite_streams_end() {
    // A response that streams and then finishes must close once the closure
    // is done, for a list stream and a byte stream alike. curl waits for the
    // end of the body; a response left open ends on its timeout (exit 28).
    let closure = r#"{|req|
        if $req.path == "/list" { 1..3 | each {|n| $"($n)\n" } } else { ^printf "a\nb\n" }
    }"#;
    let server = TestServer::new("127.0.0.1:0", closure, false).await;
    for (path, want) in [("/list", "1\n2\n3\n"), ("/bytes", "a\nb\n")] {
        let out = tokio::process::Command::new("curl")
            .args([
                "-sN",
                "--max-time",
                "5",
                &format!("{}{path}", server.address),
            ])
            .output()
            .await
            .expect("curl");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{path}: the response never ended (curl exit 28 is its timeout)"
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{path}");
    }
}

/// The next jsonl log line, parsed; fails if one doesn't come within 5s.
async fn next_log_line(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) -> serde_json::Value {
    let line = timeout(std::time::Duration::from_secs(5), lines.next_line())
        .await
        .expect("no log line within 5s")
        .unwrap()
        .expect("stdout closed");
    serde_json::from_str(&line).unwrap_or_else(|_| panic!("stdout line is not JSON: {line}"))
}

/// With `--log-format jsonl`, an error running the handler goes to stdout as a
/// JSON line, like every other log event, and nothing goes to stderr.
#[tokio::test]
async fn test_jsonl_handler_error_is_a_log_line() {
    let mut child = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"))
        .args(["--log-format", "jsonl", "127.0.0.1:0", "-c"])
        .arg(r#"{|req| error make {msg: "boom"}}"#)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut stderr = child.stderr.take().unwrap();

    let started = next_log_line(&mut lines).await;
    let address = started["address"].as_str().unwrap().to_string();
    let out = tokio::process::Command::new("curl")
        .args(["-s", "-o", "/dev/null", "-w", "%{http_code}", &address])
        .output()
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "500");

    let mut errors = Vec::new();
    while errors.len() < 2 {
        let event = next_log_line(&mut lines).await;
        if event["message"] == "error" {
            errors.push(event["error"].as_str().unwrap().to_string());
        }
    }
    // The script's own error and the request's failure, in either order.
    assert!(errors.iter().any(|e| e.contains("boom")), "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("Error handling request")),
        "{errors:?}"
    );

    child.kill().await.unwrap();
    let mut err = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut err)
        .await
        .unwrap();
    assert_eq!(err, "", "nothing should reach stderr");
}

/// A script that can't be read ends the server, and with `--log-format jsonl`
/// the reason is the last line on stdout, written before it exits.
#[tokio::test]
async fn test_jsonl_fatal_error_is_logged_before_exit() {
    let output = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"))
        .args(["--log-format", "jsonl", "127.0.0.1:0", "/no/such/script.nu"])
        .output()
        .await
        .expect("Failed to run http-nu");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let last: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["message"], "error");
    assert!(
        last["error"]
            .as_str()
            .unwrap()
            .starts_with("Error reading /no/such/script.nu"),
        "{last}"
    );
}

/// The JSON log has only the allowed headers, and empty query values.
#[tokio::test]
async fn test_log_leaves_out_secrets() {
    let mut cmd = tokio::process::Command::new(assert_cmd::cargo::cargo_bin!("http-nu"));
    cmd.arg("--log-format")
        .arg("jsonl")
        .arg("127.0.0.1:0")
        .arg("-c")
        .arg(r#"{|req| "ok" | metadata set { merge {'http.response': {headers: {"set-cookie": "s=SECRET-SET-COOKIE"}}} } }"#);

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Failed to start http-nu server");

    let stdout = child.stdout.take().unwrap();
    let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut addr_tx = Some(addr_tx);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if addr_tx.is_some() {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(addr_str) = json.get("address").and_then(|a| a.as_str()) {
                        if let Some(tx) = addr_tx.take() {
                            let _ = tx.send(addr_str.trim().to_string());
                        }
                    }
                }
            }
            let _ = line_tx.send(line);
        }
    });

    let address = timeout(START_WAIT, addr_rx)
        .await
        .expect("Failed to get address")
        .expect("Channel closed");

    let output = tokio::process::Command::new("curl")
        .arg("-s")
        .arg("-u")
        .arg("SECRET-KEY:")
        .arg("-H")
        .arg("Cookie: s=SECRET-COOKIE")
        .arg("-H")
        .arg("X-Api-Key: SECRET-API-KEY")
        .arg(format!("{address}/p?token=SECRET-TOKEN&page=2"))
        .output()
        .await
        .expect("curl failed");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");

    let mut lines = Vec::new();
    while let Ok(Some(line)) = timeout(std::time::Duration::from_millis(500), line_rx.recv()).await
    {
        lines.push(line);
    }
    let _ = child.kill().await;

    let log = lines.join("\n");
    assert!(
        log.contains("\"message\":\"request\""),
        "no request event: {log}"
    );
    assert!(!log.contains("SECRET"), "a secret reached the log: {log}");
    assert!(log.contains("/p?token=&page="), "query keys kept: {log}");
}
