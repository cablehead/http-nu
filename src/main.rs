use std::io::Read;
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Duration;

use arc_swap::ArcSwap;
use clap::Parser;
use http_nu::{
    engine::{off_runtime, script_to_engine, HttpNuOptions},
    handler::{handle, AppConfig, ConnectionClosed},
    listener::{ClientCa, TlsConfig},
    logging::{
        self, init_broadcast, log_reloaded, log_started, log_stop_timed_out, log_stopped,
        log_stopping, run_human_handler, run_jsonl_handler, StartupOptions,
    },
    store::Store,
    Engine, Listener,
};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HttpConnectionBuilder;
use hyper_util::server::graceful::GracefulShutdown;
use notify::{RecursiveMode, Watcher};
use tokio::signal;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Parser, Debug)]
#[clap(version)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// Address to listen on [HOST]:PORT or <PATH> for Unix domain socket
    #[clap(value_parser)]
    addr: Option<String>,

    /// Path to PEM file containing certificate and private key
    #[clap(short, long)]
    tls: Option<PathBuf>,

    /// PEM file of the certificate authorities whose client certificates to
    /// accept (mutual TLS); a client without one is refused
    #[clap(long = "tls-client-ca", requires = "tls")]
    tls_client_ca: Option<PathBuf>,

    /// With --tls-client-ca, let a client without a certificate connect too
    #[clap(long = "tls-client-optional", requires = "tls_client_ca")]
    tls_client_optional: bool,

    /// Load a Nushell plugin from the specified path (can be used multiple times)
    #[clap(long = "plugin", global = true, value_parser)]
    plugins: Vec<PathBuf>,

    /// Script file to run, or '-' to read from stdin
    #[clap(value_parser)]
    script: Option<String>,

    /// Run script from command line instead of file
    #[clap(short = 'c', long = "commands", conflicts_with_all = ["watch", "script"])]
    commands: Option<String>,

    /// Watch for script changes and reload automatically.
    /// For file scripts: watches the script's directory for any changes.
    /// For stdin (-): reads null-terminated scripts for hot reload.
    #[clap(short = 'w', long = "watch")]
    watch: bool,

    /// Log format: human (live-updating) or jsonl (structured)
    #[clap(long, default_value = "human")]
    log_format: LogFormat,

    /// Headers to log, comma separated; other headers are not logged
    #[clap(long, value_delimiter = ',', default_values = logging::DEFAULT_LOG_HEADERS)]
    log_headers: Vec<String>,

    /// Path to store directory (enables .cat, .append, .cas commands)
    #[cfg(feature = "cross-stream")]
    #[clap(long, help_heading = "cross.stream")]
    store: Option<PathBuf>,

    /// Enable actors, services, and actions
    #[cfg(feature = "cross-stream")]
    #[clap(long, requires = "store", help_heading = "cross.stream")]
    services: bool,

    /// Load handler closure from a store topic (use with -w to live-reload on changes)
    #[cfg(feature = "cross-stream")]
    #[clap(
        long,
        requires = "store",
        conflicts_with_all = ["script", "commands"],
        value_name = "TOPIC",
        help_heading = "cross.stream"
    )]
    topic: Option<String>,

    /// Expose API on additional address ([HOST]:PORT or iroh://)
    #[cfg(feature = "cross-stream")]
    #[clap(
        long,
        requires = "store",
        value_name = "ADDR",
        help_heading = "cross.stream"
    )]
    expose: Option<String>,

    /// Development mode: relaxes security defaults (e.g. omits Secure flag on cookies)
    #[clap(long, global = true)]
    dev: bool,

    /// Serve the embedded Datastar JS bundle at /datastar@<version>.js
    #[clap(long)]
    datastar: bool,

    /// Serve the embedded Datastar bundle that includes Rocket, at
    /// /datastar-rocket@<version>.js, in place of --datastar's
    #[clap(long, conflicts_with = "datastar")]
    datastar_rocket: bool,

    /// Trust proxies from these CIDR ranges for X-Forwarded-For parsing
    #[clap(long = "trust-proxy", value_name = "CIDR")]
    trust_proxies: Vec<ipnet::IpNet>,

    /// Run a language server for an editor on stdin and stdout, with
    /// http-nu's commands and embedded modules loaded, in place of `nu --lsp`
    #[clap(long, conflicts_with_all = ["addr", "script", "commands", "watch"])]
    lsp: bool,

    /// Set NU_LIB_DIRS for module resolution (can be repeated)
    #[clap(short = 'I', long = "include-path", global = true, value_name = "PATH")]
    include_paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, clap::ValueEnum)]
enum LogFormat {
    #[default]
    Human,
    Jsonl,
}

#[derive(clap::Subcommand, Debug)]
enum Command {
    /// Evaluate a Nushell script with http-nu commands and exit
    Eval {
        /// Script file to evaluate, or '-' to read from stdin
        #[clap(value_parser)]
        file: Option<String>,

        /// Evaluate script from command line
        #[clap(short = 'c', long = "commands")]
        commands: Option<String>,

        /// Path to store directory (enables .cat, .append, .cas commands)
        #[cfg(feature = "cross-stream")]
        #[clap(long)]
        store: Option<PathBuf>,

        /// Enable actors, services, and actions (requires --store)
        #[cfg(feature = "cross-stream")]
        #[clap(long)]
        services: bool,

        /// Define $DATASTAR_JS_PATH and related Datastar consts
        #[clap(long)]
        datastar: bool,

        /// Report the Rocket bundle in $HTTP_NU, as --datastar-rocket does
        #[clap(long, conflicts_with = "datastar")]
        datastar_rocket: bool,
    },
}

/// `http-nu --lsp`: Nushell's language server over an engine with http-nu's
/// commands, embedded modules, plugins and `-I` paths, so an editor checks a
/// script as http-nu will run it. The store's commands need a store, so they
/// are not loaded.
fn run_lsp(args: &Args) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut engine = Engine::new()?;
    engine.load_plugins(&args.plugins)?;
    engine.add_custom_commands()?;
    engine.set_lib_dirs(&args.include_paths)?;
    engine.set_http_nu_const(&HttpNuOptions {
        dev: args.dev,
        ..Default::default()
    })?;
    let mut state = engine.state;
    state.is_lsp = true;
    state.finish_startup();
    nu_lsp::LanguageServer::initialize_stdio_connection(state)
        .and_then(|server| server.serve_requests())
        .map_err(|e| format!("{e:?}").into())
}

/// Creates and configures the base engine with all commands and signals.
fn create_base_engine(
    interrupt: Arc<AtomicBool>,
    mut engine: Engine,
    include_paths: &[PathBuf],
    store: Option<&Store>,
    options: &HttpNuOptions,
) -> Result<Engine, Box<dyn std::error::Error + Send + Sync>> {
    engine.add_custom_commands()?;
    engine.set_lib_dirs(include_paths)?;
    engine.set_http_nu_const(options)?;

    if let Some(store) = store {
        store.configure_engine(&mut engine)?;
    }

    engine.set_signals(interrupt);
    Ok(engine)
}

/// Read script from file, convert to engine, send through `tx`. If `watch` is true,
/// spawn a watcher that re-reads, converts, and sends on changes.
async fn file_source(
    path: &str,
    watch: bool,
    ignore: Option<PathBuf>,
    base_engine: Engine,
    tx: mpsc::Sender<Engine>,
) {
    let content = std::fs::read_to_string(path)
        .unwrap_or_else(|e| logging::exit_with_error(&format!("Error reading {path}: {e}")));

    let script_path = PathBuf::from(path)
        .canonicalize()
        .unwrap_or_else(|e| logging::exit_with_error(&format!("Error resolving {path}: {e}")));

    if let Some(engine) = script_to_engine(&base_engine, &content, Some(&script_path)) {
        tx.send(engine).await.expect("channel closed unexpectedly");
    }

    if watch {
        std::thread::spawn(move || {
            let watch_dir = script_path.parent().unwrap_or(&script_path).to_path_buf();

            let (raw_tx, raw_rx) = std::sync::mpsc::channel();

            let mut watcher =
                notify::recommended_watcher(raw_tx).expect("Failed to create watcher");

            watcher
                .watch(&watch_dir, RecursiveMode::Recursive)
                .expect("Failed to watch directory");

            let debounce = Duration::from_millis(100);
            let mut pending_reload = false;

            loop {
                let timeout = if pending_reload {
                    debounce
                } else {
                    Duration::from_secs(86400)
                };

                match raw_rx.recv_timeout(timeout) {
                    Ok(Ok(event)) => {
                        use notify::EventKind;
                        let dominated_by = matches!(
                            event.kind,
                            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                        );
                        // Skip events whose paths all fall under an ignored
                        // directory (e.g. --store). An event that also touches
                        // the script or any other file still reloads.
                        let all_ignored = ignore.as_ref().is_some_and(|dir| {
                            !event.paths.is_empty()
                                && event.paths.iter().all(|p| p.starts_with(dir))
                        });
                        if dominated_by && !all_ignored {
                            pending_reload = true;
                        }
                    }
                    Ok(Err(e)) => {
                        logging::log_error(&format!("Watch error: {e:?}"));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if pending_reload {
                            pending_reload = false;
                            match std::fs::read_to_string(&script_path) {
                                Ok(content) => {
                                    if let Some(engine) =
                                        script_to_engine(&base_engine, &content, Some(&script_path))
                                    {
                                        if tx.blocking_send(engine).is_err() {
                                            break;
                                        }
                                    }
                                }
                                Err(e) => {
                                    logging::log_error(&format!("Error reading script file: {e}"));
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        break;
                    }
                }
            }
        });
    }
}

/// Read script from stdin, convert to engine, send through `tx`. If `watch` is true,
/// spawn a reader that reads null-terminated scripts for hot reload.
async fn stdin_source(watch: bool, base_engine: Engine, tx: mpsc::Sender<Engine>) {
    if watch {
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut buffer = Vec::new();
            let mut byte = [0u8; 1];

            loop {
                buffer.clear();

                // Read until null terminator or EOF
                loop {
                    match stdin.read(&mut byte) {
                        Ok(0) => break, // EOF
                        Ok(_) => {
                            if byte[0] == b'\0' {
                                break;
                            }
                            buffer.push(byte[0]);
                        }
                        Err(e) => {
                            logging::log_error(&format!("Error reading stdin: {e}"));
                            return;
                        }
                    }
                }

                if buffer.is_empty() {
                    break;
                }

                let script = String::from_utf8_lossy(&buffer).into_owned();

                if let Some(engine) = script_to_engine(&base_engine, &script, None) {
                    if tx.blocking_send(engine).is_err() {
                        break;
                    }
                }
            }
        });
    } else {
        let mut content = String::new();
        std::io::stdin()
            .read_to_string(&mut content)
            .expect("Failed to read from stdin");
        if let Some(engine) = script_to_engine(&base_engine, &content, None) {
            tx.send(engine).await.expect("channel closed unexpectedly");
        }
    }
}

async fn serve(
    addr: String,
    tls: Option<PathBuf>,
    client_ca: Option<ClientCa>,
    mut rx: mpsc::Receiver<Engine>,
    config: AppConfig,
    start_time: std::time::Instant,
    startup_options: StartupOptions,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    // Wait for first valid engine from source, but allow shutdown to interrupt
    let first_engine = tokio::select! {
        engine = rx.recv() => engine.unwrap_or_else(|| {
            logging::exit_with_error("no engine received - source closed without providing a valid engine")
        }),
        _ = &mut shutdown => {
            log_stopped();
            return Ok(());
        }
    };

    let engine = Arc::new(ArcSwap::from_pointee(first_engine));

    // Spawn task to receive engines and swap in new ones
    let engine_updater = engine.clone();
    tokio::spawn(async move {
        while let Some(new_engine) = rx.recv().await {
            // Cancel SSE streams on old engine
            engine_updater.load().sse_cancel_token.cancel();
            engine_updater.store(Arc::new(new_engine));
            log_reloaded();
        }
    });

    // Configure TLS if enabled
    let tls_config = if let Some(pem_path) = tls {
        Some(TlsConfig::from_pem(pem_path, client_ca)?)
    } else {
        None
    };

    let tls_enabled = tls_config.is_some();
    let mut listener = Listener::bind(&addr, tls_config).await?;
    let startup_ms = start_time.elapsed().as_millis();
    let addr_display = {
        let raw = format!("{listener}");
        // Format TCP addresses as clickable URLs, leave Unix sockets as-is
        if raw.starts_with('/') {
            raw
        } else {
            // Strip " (TLS)" suffix from Listener's Display
            let addr = raw.strip_suffix(" (TLS)").unwrap_or(&raw);
            if tls_enabled {
                format!("https://{addr}")
            } else {
                format!("http://{addr}")
            }
        }
    };
    log_started(&addr_display, startup_ms, startup_options);

    // HTTP/1 + HTTP/2 auto-detection builder
    let http_builder = HttpConnectionBuilder::new(TokioExecutor::new());

    // Graceful shutdown tracker for all connections
    let graceful = GracefulShutdown::new();

    // Wrap config in Arc for sharing across connections
    let config = Arc::new(config);

    loop {
        tokio::select! {
            result = listener.accept() => {
                match result {
                    Ok((accepted, remote_addr)) => {
                        let engine = engine.clone();
                        let config = config.clone();
                        let http_builder = http_builder.clone();
                        let watcher = graceful.watcher();

                        // The TLS handshake runs here, on the connection's own
                        // task: a client that never finishes it holds up only
                        // itself, while the loop goes on accepting others.
                        tokio::task::spawn(async move {
                            let (stream, client_cert) = match accepted.ready().await {
                                Ok(ready) => ready,
                                Err(err) => {
                                    logging::log_error(&format!("Error accepting connection: {err}"));
                                    return;
                                }
                            };
                            let io = TokioIo::new(stream);
                            let client_cert = client_cert
                                .as_deref()
                                .and_then(http_nu::request::ClientCert::from_der);

                            // Cancelled once hyper is done with this connection,
                            // including when the client hangs up mid-request:
                            // kills whatever its requests are still running.
                            let closed = CancellationToken::new();
                            let conn_closed = closed.clone();

                            let service = service_fn(move |mut req: hyper::Request<_>| {
                                req.extensions_mut()
                                    .insert(ConnectionClosed(conn_closed.clone()));
                                if let Some(cert) = &client_cert {
                                    req.extensions_mut().insert(cert.clone());
                                }
                                handle(engine.clone(), remote_addr, config.clone(), req)
                            });

                            // serve_connection_with_upgrades supports HTTP/1 and HTTP/2
                            let conn = http_builder.serve_connection_with_upgrades(io, service);

                            // Watch this connection for graceful shutdown
                            let conn = watcher.watch(conn.into_owned());

                            let _closed = closed.drop_guard();
                            if let Err(err) = conn.await {
                                // Suppress errors normal for client disconnect
                                if let Some(hyper_err) = err.downcast_ref::<hyper::Error>() {
                                    if hyper_err.is_incomplete_message()
                                        || hyper_err.is_body_write_aborted()
                                    {
                                        return;
                                    }
                                }
                                logging::log_error(&format!("Connection error: {err}"));
                            }
                        });
                    }
                    Err(err) => {
                        logging::log_error(&format!("Error accepting connection: {err}"));
                        continue;
                    }
                }
            }
            _ = &mut shutdown => {
                break;
            }
        }
    }

    // A UNIX socket's file outlives its listener: remove it, so the path no
    // longer looks like a server that's running.
    if let Some(path) = listener.socket_path() {
        let _ = std::fs::remove_file(path);
    }

    // Cancel SSE streams so they don't hold connections open.
    // New connections are no longer accepted (broke out of accept loop above),
    // so SSE clients won't reconnect.
    engine.load().sse_cancel_token.cancel();

    // Graceful shutdown: wait for inflight connections to complete
    let inflight = graceful.count();
    let mut timed_out = false;

    if inflight > 0 {
        log_stopping(inflight);

        // Ctrl-C drains like SIGTERM; a second Ctrl-C stops the wait.
        tokio::select! {
            _ = graceful.shutdown() => {}
            _ = tokio::time::sleep(Duration::from_secs(10)) => {
                timed_out = true;
            }
            _ = signal::ctrl_c() => {
                timed_out = true;
            }
        }
    }

    if timed_out {
        kill_jobs(&engine.load());
        log_stop_timed_out();
    } else {
        log_stopped();
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

/// Stop whatever is still running once shutdown stops waiting: interrupt the
/// engine and kill every job, which ends each request still in flight.
fn kill_jobs(engine: &Engine) {
    engine.state.signals().trigger();
    if let Ok(mut jobs) = engine.state.jobs.lock() {
        let job_ids: Vec<_> = jobs.iter().map(|(id, _)| id).collect();
        for id in job_ids {
            let _ = jobs.kill_and_remove(id);
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args = Args::parse();

    // Before logging starts: the editor reads stdout, and it holds only LSP.
    if args.lsp {
        return run_lsp(&args);
    }

    // Set up logging handler based on log format (both spawn dedicated threads)
    logging::set_log_headers(args.log_headers.clone());
    let rx = init_broadcast();
    logging::hold(match args.log_format {
        LogFormat::Human => run_human_handler(rx),
        LogFormat::Jsonl => run_jsonl_handler(rx),
    });
    logging::log_panics();

    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("failed to install default rustls CryptoProvider");

    // Initialize nu_command's TLS crypto provider
    nu_command::tls::CRYPTO_PROVIDER
        .default()
        .then_some(())
        .expect("failed to set nu_command crypto provider");

    // Set up interrupt signal
    let interrupt = Arc::new(AtomicBool::new(false));

    // Hold a persistent connection to the in-memory sqlite database so that
    // `stor` commands work. The shared-cache in-memory database is destroyed
    // when the last connection closes, so we keep one alive for the lifetime
    // of the process.
    let _stor_db = nu_command::open_connection_in_memory_custom()?;

    // Handle subcommands
    if let Some(Command::Eval {
        file,
        commands,
        #[cfg(feature = "cross-stream")]
        store,
        #[cfg(feature = "cross-stream")]
        services,
        datastar,
        datastar_rocket,
    }) = args.command
    {
        let (script, script_path) = match (&file, &commands) {
            (Some(_), Some(_)) => {
                eprintln!("Error: cannot specify both file and --commands");
                std::process::exit(1);
            }
            (None, None) => {
                eprintln!("Error: provide a file or use --commands");
                std::process::exit(1);
            }
            (Some(path), None) if path == "-" => {
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf)?;
                (buf, None)
            }
            (Some(path), None) => {
                let p = PathBuf::from(path).canonicalize()?;
                (std::fs::read_to_string(&p)?, Some(p))
            }
            (None, Some(cmd)) => (cmd.clone(), None),
        };

        // Plugins load once; the processors' base engine is a clone.
        let mut engine = Engine::new()?;
        engine.load_plugins(&args.plugins)?;
        #[cfg(feature = "cross-stream")]
        let plugin_engine = engine.clone();
        engine.add_custom_commands()?;
        engine.set_lib_dirs(&args.include_paths)?;

        #[cfg(feature = "cross-stream")]
        let store_path = store.as_ref().map(|p| p.display().to_string());
        #[cfg(not(feature = "cross-stream"))]
        let store_path: Option<String> = None;

        engine.set_http_nu_const(&HttpNuOptions {
            dev: args.dev,
            datastar,
            datastar_rocket,
            store: store_path,
            ..Default::default()
        })?;

        #[cfg(feature = "cross-stream")]
        if let Some(ref path) = store {
            // --services switches us from the bare `from_inner` (no API
            // server, no actor/service/action dispatchers) to the full
            // `init` path the server uses, so actors actually run during
            // eval. Without --store this flag is a no-op (we never enter
            // this branch); the dispatcher needs a real keyspace.
            let eval_store = if services {
                Store::init(path.clone(), true, args.expose.clone(), plugin_engine).await?
            } else {
                let xs_store = xs::store::Store::new(path.clone())?;
                Store::from_inner(xs_store, path.clone())
            };
            eval_store.configure_engine(&mut engine)?;
        } else if services {
            eprintln!("Error: --services requires --store");
            std::process::exit(1);
        }

        engine.set_signals(interrupt.clone());

        let exit_code = match off_runtime(|| engine.eval(&script, script_path.as_deref())) {
            Ok(value) => {
                let output = value.to_expanded_string(" ", &engine.state.config);
                if !output.is_empty() {
                    println!("{output}");
                }
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
        logging::finish();
        std::process::exit(exit_code);
    }

    // Server mode (default)
    let Some(addr) = args.addr else {
        eprintln!("Usage: http-nu <ADDR> [OPTIONS]");
        eprintln!("       http-nu eval [OPTIONS]");
        eprintln!("\nRun `http-nu --help` for more information.");
        std::process::exit(1);
    };

    // Create channel for engines
    let (tx, rx) = mpsc::channel::<Engine>(1);

    // Plugins load once. The handler engine and the store's processors both
    // start from clones of this engine, so they share one process per plugin.
    let mut plugin_engine = Engine::new()?;
    plugin_engine.load_plugins(&args.plugins)?;

    // Create cross.stream store if --store is specified
    // Opening the store happens before the cold-start timer below, so it is
    // timed on its own: store_ms in the started line.
    #[cfg(feature = "cross-stream")]
    let (mut store, store_ms) = match args.store {
        Some(ref path) => {
            let opening = std::time::Instant::now();
            match Store::init(
                path.clone(),
                args.services,
                args.expose.clone(),
                plugin_engine.clone(),
            )
            .await
            {
                Ok(store) => (Some(store), Some(opening.elapsed().as_millis() as u64)),
                Err(e) => logging::exit_with_error(&format!(
                    "Failed to open store at {}: {e}",
                    path.display()
                )),
            }
        }
        None => (None, None),
    };
    #[cfg(not(feature = "cross-stream"))]
    let (mut store, store_ms): (Option<Store>, Option<u64>) = (None, None);

    // Build $HTTP_NU options from CLI args
    let http_nu_options = HttpNuOptions {
        dev: args.dev,
        datastar: args.datastar,
        datastar_rocket: args.datastar_rocket,
        watch: args.watch,
        tls: args.tls.as_ref().map(|p| p.display().to_string()),
        #[cfg(feature = "cross-stream")]
        store: args.store.as_ref().map(|p| p.display().to_string()),
        #[cfg(not(feature = "cross-stream"))]
        store: None,
        #[cfg(feature = "cross-stream")]
        topic: args.topic.clone(),
        #[cfg(not(feature = "cross-stream"))]
        topic: None,
        #[cfg(feature = "cross-stream")]
        expose: args.expose.clone(),
        #[cfg(not(feature = "cross-stream"))]
        expose: None,
        #[cfg(feature = "cross-stream")]
        services: args.services,
        #[cfg(not(feature = "cross-stream"))]
        services: false,
    };

    // Cold-start timer: spans engine build + handler evaluation (including
    // serve.nu's SPLASH_STATES slurp and any module/template compilation) +
    // listener bind. Created here, before the synchronous source eval below,
    // so startup_ms reflects real startup rather than just the bind.
    let start_time = std::time::Instant::now();

    // Create base engine with commands, signals, and plugins
    let base_engine = create_base_engine(
        interrupt.clone(),
        plugin_engine,
        &args.include_paths,
        store.as_ref(),
        &http_nu_options,
    )?;

    // Source: --topic (direct store read, with optional watch for live-reload)
    #[cfg(feature = "cross-stream")]
    let tx = if let (Some(ref topic), Some(ref store)) = (&args.topic, &store) {
        store
            .topic_source(topic, args.watch, base_engine.clone(), tx)
            .await;
        None
    } else {
        Some(tx)
    };
    #[cfg(not(feature = "cross-stream"))]
    let tx = Some(tx);

    // Source: file, stdin, or --commands
    if let Some(tx) = tx {
        match (&args.script, &args.commands) {
            (Some(_), Some(_)) => unreachable!(), // clap conflicts_with
            (None, Some(_)) if args.watch => unreachable!(), // clap conflicts_with
            (None, None) => {
                eprintln!("Error: provide a script file, --commands, or --topic");
                std::process::exit(1);
            }
            (None, Some(cmd)) => {
                if let Some(engine) = script_to_engine(&base_engine, cmd, None) {
                    tx.send(engine).await.expect("channel closed unexpectedly");
                }
            }
            (Some(path), None) if path == "-" => {
                stdin_source(args.watch, base_engine.clone(), tx).await;
            }
            (Some(path), None) => {
                // Don't reload on writes under --store: the store mutates on
                // its own (and re-registers actors/services under --services,
                // which would loop). Canonicalized to match notify's paths.
                #[cfg(feature = "cross-stream")]
                let ignore = args.store.as_ref().and_then(|p| p.canonicalize().ok());
                #[cfg(not(feature = "cross-stream"))]
                let ignore: Option<PathBuf> = None;
                file_source(path, args.watch, ignore, base_engine.clone(), tx).await;
            }
        }
    }

    let startup_options = StartupOptions {
        watch: args.watch,
        tls: args.tls.as_ref().map(|p| p.display().to_string()),
        #[cfg(feature = "cross-stream")]
        store: args.store.as_ref().map(|p| p.display().to_string()),
        #[cfg(not(feature = "cross-stream"))]
        store: None,
        store_ms,
        #[cfg(feature = "cross-stream")]
        topic: args.topic.clone(),
        #[cfg(not(feature = "cross-stream"))]
        topic: None,
        #[cfg(feature = "cross-stream")]
        expose: args.expose.clone(),
        #[cfg(not(feature = "cross-stream"))]
        expose: None,
        #[cfg(feature = "cross-stream")]
        services: args.services,
        #[cfg(not(feature = "cross-stream"))]
        services: false,
        datastar: args.datastar,
        datastar_rocket: args.datastar_rocket,
    };

    let client_ca = args.tls_client_ca.map(|path| ClientCa {
        path,
        optional: args.tls_client_optional,
    });
    serve(
        addr,
        args.tls,
        client_ca,
        rx,
        AppConfig {
            trusted_proxies: args.trust_proxies,
            datastar: args.datastar,
            datastar_rocket: args.datastar_rocket,
            dev: args.dev,
        },
        start_time,
        startup_options,
    )
    .await?;

    if let Some(store) = &mut store {
        store.shutdown().await;
    }

    logging::finish();
    Ok(())
}
