use crate::bus::Bus;
use crate::logging::log_print;
use crate::response::{Response, ResponseBodyType};
use nu_engine::command_prelude::*;
use nu_protocol::{
    shell_error::generic::GenericError, ByteStream, ByteStreamType, Category, Config, CustomValue,
    PipelineData, PipelineMetadata, ShellError, Signature, Span, SyntaxShape, Type, Value,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use tokio::sync::oneshot;

use minijinja::{path_loader, AutoEscape, Environment};
use std::sync::{Arc, OnceLock, RwLock};

use syntect::html::{ClassStyle, ClassedHTMLGenerator};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

// === Template Cache ===

type TemplateCache = RwLock<HashMap<u128, Arc<Environment<'static>>>>;

static TEMPLATE_CACHE: OnceLock<TemplateCache> = OnceLock::new();

fn get_cache() -> &'static TemplateCache {
    TEMPLATE_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn hash_source_and_path(source: &str, base_dir: &std::path::Path) -> u128 {
    let mut data = source.as_bytes().to_vec();
    data.extend_from_slice(base_dir.to_string_lossy().as_bytes());
    xxhash_rust::xxh3::xxh3_128(&data)
}

/// Compile template and insert into cache. Returns hash.
fn compile_template(source: &str, base_dir: &std::path::Path) -> Result<u128, minijinja::Error> {
    compile_template_with_loader(source, base_dir, path_loader(base_dir))
}

/// Compile template with a custom loader and insert into cache. Returns hash.
fn compile_template_with_loader<F>(
    source: &str,
    base_dir: &std::path::Path,
    loader: F,
) -> Result<u128, minijinja::Error>
where
    F: Fn(&str) -> Result<Option<String>, minijinja::Error> + Send + Sync + 'static,
{
    let hash = hash_source_and_path(source, base_dir);

    let mut cache = get_cache().write().unwrap();
    if cache.contains_key(&hash) {
        return Ok(hash);
    }

    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| AutoEscape::Html);
    env.set_loader(loader);
    env.add_template_owned("template".to_string(), source.to_string())?;
    cache.insert(hash, Arc::new(env));
    Ok(hash)
}

/// Get compiled template from cache by hash.
fn get_compiled(hash: u128) -> Option<Arc<Environment<'static>>> {
    get_cache().read().unwrap().get(&hash).map(Arc::clone)
}

/// Load the latest content for a store topic.
#[cfg(feature = "cross-stream")]
fn load_topic_content(store: &xs::store::Store, topic: &str) -> Option<String> {
    let options = xs::store::ReadOptions::builder()
        .follow(xs::store::FollowOption::Off)
        .topic(topic.to_string())
        .last(1_usize)
        .build();
    let frame = store.read_sync(options).last()?;
    let hash = frame.hash?;
    let bytes = store.cas_read_sync(&hash).ok()?;
    String::from_utf8(bytes).ok()
}

// === CompiledTemplate CustomValue ===

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompiledTemplate {
    hash: u128,
}

impl CompiledTemplate {
    /// Render this template with the given context
    pub fn render(&self, context: &minijinja::Value) -> Result<String, minijinja::Error> {
        let env = get_compiled(self.hash).expect("template not in cache");
        let tmpl = env.get_template("template")?;
        tmpl.render(context)
    }
}

#[typetag::serde]
impl CustomValue for CompiledTemplate {
    fn clone_value(&self, span: Span) -> Value {
        Value::custom(Box::new(self.clone()), span)
    }

    fn type_name(&self) -> String {
        "CompiledTemplate".into()
    }

    fn to_base_value(&self, span: Span) -> Result<Value, ShellError> {
        Ok(Value::string(format!("{:032x}", self.hash), span))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_mut_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

thread_local! {
    pub static RESPONSE_TX: RefCell<Option<oneshot::Sender<Response>>> = const { RefCell::new(None) };
}

#[derive(Clone)]
pub struct StaticCommand;

impl Default for StaticCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl StaticCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for StaticCommand {
    fn name(&self) -> &str {
        ".static"
    }

    fn description(&self) -> &str {
        "Serve static files from a directory"
    }

    fn signature(&self) -> Signature {
        Signature::build(".static")
            .required("root", SyntaxShape::String, "root directory path")
            .required("path", SyntaxShape::String, "request path")
            .named(
                "fallback",
                SyntaxShape::String,
                "fallback file when request missing",
                None,
            )
            .input_output_types(vec![(Type::Nothing, Type::Nothing)])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let root: String = call.req(engine_state, stack, 0)?;
        let path: String = call.req(engine_state, stack, 1)?;

        let fallback: Option<String> = call.get_flag(engine_state, stack, "fallback")?;

        let found = crate::static_files::find(Path::new(&root), &path, fallback.as_deref())
            .map_err(|err| {
                ShellError::Generic(GenericError::new(
                    "Failed to read static file",
                    err.to_string(),
                    call.head,
                ))
            })?;
        let response = Response {
            status: 200,
            headers: HashMap::new(),
            body_type: ResponseBodyType::Static { path, found },
        };

        RESPONSE_TX.with(|tx| -> Result<_, ShellError> {
            if let Some(tx) = tx.borrow_mut().take() {
                tx.send(response).map_err(|_| {
                    ShellError::Generic(GenericError::new(
                        "Failed to send response",
                        "Channel closed",
                        call.head,
                    ))
                })?;
            }
            Ok(())
        })?;

        Ok(PipelineData::Empty)
    }
}

const LINE_ENDING: &str = "\n";

#[derive(Clone)]
pub struct StaticHrefCommand;

impl Default for StaticHrefCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl StaticHrefCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for StaticHrefCommand {
    fn name(&self) -> &str {
        ".static-href"
    }

    fn description(&self) -> &str {
        "Add a static file's version to its path, as ?v="
    }

    fn extra_description(&self) -> &str {
        "Returns the path with ?v= set to the first 8 hex digits of the file's xxh3 hash. The file is read from root. When a request's ?v= matches the file's hash, .static sends cache-control: public, max-age=31536000, immutable. Otherwise it sends no-cache. If the file is missing, the path is returned unchanged."
    }

    fn signature(&self) -> Signature {
        Signature::build(".static-href")
            .required("root", SyntaxShape::String, "root directory path")
            .required("path", SyntaxShape::String, "path of the file under root")
            .input_output_types(vec![(Type::Nothing, Type::String)])
            .category(Category::Custom("http".into()))
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![Example {
            description: "Link a stylesheet with its version",
            example: r#"$"<link rel=stylesheet href=(.static-href $dir /site.css)>""#,
            result: None,
        }]
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let root: String = call.req(engine_state, stack, 0)?;
        let path: String = call.req(engine_state, stack, 1)?;
        let href = match crate::static_files::version(std::path::Path::new(&root), &path) {
            Some(v) => format!("{path}?v={v}"),
            None => path,
        };
        Ok(Value::string(href, call.head).into_pipeline_data())
    }
}

#[derive(Clone)]
pub struct ToSse;

impl Command for ToSse {
    fn name(&self) -> &str {
        "to sse"
    }

    fn signature(&self) -> Signature {
        Signature::build("to sse")
            .input_output_types(vec![
                (Type::record(), Type::String),
                (Type::List(Box::new(Type::record())), Type::String),
            ])
            .category(Category::Formats)
    }

    fn description(&self) -> &str {
        "Convert records into text/event-stream format"
    }

    fn search_terms(&self) -> Vec<&str> {
        vec!["sse", "server", "event"]
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![Example {
            description: "Convert a record into a server-sent event",
            example: "{data: 'hello'} | to sse",
            result: Some(Value::test_string("data: hello\n\n")),
        }]
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let config = stack.get_config(engine_state);
        match input {
            PipelineData::ListStream(stream, meta) => {
                let span = stream.span();
                let cfg = config.clone();
                let iter = stream
                    .into_iter()
                    .map(move |val| event_to_string(&cfg, val));
                let stream = ByteStream::from_result_iter(
                    iter,
                    span,
                    engine_state.signals().clone(),
                    ByteStreamType::String,
                );
                Ok(PipelineData::ByteStream(stream, update_metadata(meta)))
            }
            PipelineData::Value(Value::List { vals, .. }, meta) => {
                let cfg = config.clone();
                let iter = vals.into_iter().map(move |val| event_to_string(&cfg, val));
                let span = head;
                let stream = ByteStream::from_result_iter(
                    iter,
                    span,
                    engine_state.signals().clone(),
                    ByteStreamType::String,
                );
                Ok(PipelineData::ByteStream(stream, update_metadata(meta)))
            }
            PipelineData::Value(val, meta) => {
                let out = event_to_string(&config, val)?;
                Ok(
                    Value::string(out, head)
                        .into_pipeline_data_with_metadata(update_metadata(meta)),
                )
            }
            PipelineData::Empty => Ok(PipelineData::Value(
                Value::string(String::new(), head),
                update_metadata(None),
            )),
            PipelineData::ByteStream(..) => Err(ShellError::TypeMismatch {
                err_message: "expected record input".into(),
                span: head,
            }),
        }
    }
}

fn emit_data_lines(out: &mut String, s: &str) {
    for line in s.lines() {
        out.push_str("data: ");
        out.push_str(line);
        out.push_str(LINE_ENDING);
    }
}

#[allow(clippy::result_large_err)]
fn value_to_data_string(val: &Value, config: &Config) -> Result<String, ShellError> {
    match val {
        Value::String { val, .. } => Ok(val.clone()),
        _ => {
            let json_value = value_to_json(val, config).map_err(|err| {
                ShellError::Generic(GenericError::new(
                    err.to_string(),
                    "failed to serialize json",
                    Span::unknown(),
                ))
            })?;
            serde_json::to_string(&json_value).map_err(|err| {
                ShellError::Generic(GenericError::new(
                    err.to_string(),
                    "failed to serialize json",
                    Span::unknown(),
                ))
            })
        }
    }
}

#[allow(clippy::result_large_err)]
fn event_to_string(config: &Config, val: Value) -> Result<String, ShellError> {
    let span = val.span();
    let rec = match val {
        Value::Record { val, .. } => val,
        // Propagate the original error instead of creating a new "expected record" error
        Value::Error { error, .. } => return Err(*error),
        other => {
            return Err(ShellError::TypeMismatch {
                err_message: format!("expected record, got {}", other.get_type()),
                span,
            })
        }
    };
    let mut out = String::new();
    // A `comment` field emits an SSE comment line (`: text`). Used for idle
    // keepalives; the browser ignores it but proxies keep the stream open.
    if let Some(comment) = rec.get("comment") {
        if !matches!(comment, Value::Nothing { .. }) {
            out.push_str(": ");
            out.push_str(&comment.to_expanded_string("", config));
            out.push_str(LINE_ENDING);
        }
    }
    if let Some(event) = rec.get("event") {
        if !matches!(event, Value::Nothing { .. }) {
            out.push_str("event: ");
            out.push_str(&event.to_expanded_string("", config));
            out.push_str(LINE_ENDING);
        }
    }
    if let Some(id) = rec.get("id") {
        if !matches!(id, Value::Nothing { .. }) {
            out.push_str("id: ");
            out.push_str(&id.to_expanded_string("", config));
            out.push_str(LINE_ENDING);
        }
    }
    if let Some(retry) = rec.get("retry") {
        if !matches!(retry, Value::Nothing { .. }) {
            out.push_str("retry: ");
            out.push_str(&retry.to_expanded_string("", config));
            out.push_str(LINE_ENDING);
        }
    }
    if let Some(data) = rec.get("data") {
        if !matches!(data, Value::Nothing { .. }) {
            match data {
                Value::List { vals, .. } => {
                    for item in vals {
                        emit_data_lines(&mut out, &value_to_data_string(item, config)?);
                    }
                }
                _ => {
                    emit_data_lines(&mut out, &value_to_data_string(data, config)?);
                }
            }
        }
    }
    out.push_str(LINE_ENDING);
    Ok(out)
}

fn value_to_json(val: &Value, config: &Config) -> serde_json::Result<serde_json::Value> {
    Ok(match val {
        Value::Bool { val, .. } => serde_json::Value::Bool(*val),
        Value::Int { val, .. } => serde_json::Value::from(*val),
        Value::Float { val, .. } => serde_json::Number::from_f64(*val)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::String { val, .. } => serde_json::Value::String(val.clone()),
        Value::List { vals, .. } => serde_json::Value::Array(
            vals.iter()
                .map(|v| value_to_json(v, config))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Record { val, .. } => {
            let mut map = serde_json::Map::new();
            for (k, v) in val.iter() {
                map.insert(k.clone(), value_to_json(v, config)?);
            }
            serde_json::Value::Object(map)
        }
        Value::Nothing { .. } => serde_json::Value::Null,
        other => serde_json::Value::String(other.to_expanded_string("", config)),
    })
}

fn update_metadata(metadata: Option<PipelineMetadata>) -> Option<PipelineMetadata> {
    metadata
        .map(|md| md.with_content_type(Some("text/event-stream".into())))
        .or_else(|| {
            Some(PipelineMetadata::default().with_content_type(Some("text/event-stream".into())))
        })
}

#[derive(Clone)]
pub struct ReverseProxyCommand;

impl Default for ReverseProxyCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl ReverseProxyCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for ReverseProxyCommand {
    fn name(&self) -> &str {
        ".reverse-proxy"
    }

    fn description(&self) -> &str {
        "Forward HTTP requests to a backend server"
    }

    fn signature(&self) -> Signature {
        Signature::build(".reverse-proxy")
            .required(
                "target_url",
                SyntaxShape::String,
                "backend URL to proxy to, or unix:<path> for a server on a UNIX domain socket",
            )
            .optional(
                "config",
                SyntaxShape::Record(Default::default()),
                "optional configuration (headers, preserve_host, strip_prefix, query, drop_response_headers)",
            )
            .input_output_types(vec![(Type::Any, Type::Nothing)])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let target_url: String = call.req(engine_state, stack, 0)?;

        // Convert input pipeline data to bytes for request body
        let request_body = match input {
            PipelineData::Empty => Vec::new(),
            PipelineData::Value(value, _) => crate::response::value_to_bytes(value),
            PipelineData::ByteStream(stream, _) => {
                // Collect all bytes from the stream
                let mut body_bytes = Vec::new();
                if let Some(mut reader) = stream.reader() {
                    loop {
                        let mut buffer = vec![0; 8192];
                        match reader.read(&mut buffer) {
                            Ok(0) => break, // EOF
                            Ok(n) => {
                                buffer.truncate(n);
                                body_bytes.extend_from_slice(&buffer);
                            }
                            Err(_) => break,
                        }
                    }
                }
                body_bytes
            }
            PipelineData::ListStream(stream, _) => {
                // Convert list stream to JSON array
                let items: Vec<_> = stream.into_iter().collect();
                let json_value = serde_json::Value::Array(
                    items
                        .into_iter()
                        .map(|v| crate::response::value_to_json(&v))
                        .collect(),
                );
                serde_json::to_string(&json_value)
                    .unwrap_or_default()
                    .into_bytes()
            }
        };

        // Parse optional config
        let config = call.opt::<Value>(engine_state, stack, 1);

        let mut headers = HashMap::new();
        let mut preserve_host = true;
        let mut strip_prefix: Option<String> = None;
        let mut query: Option<HashMap<String, String>> = None;
        let mut drop_response_headers: Vec<String> = Vec::new();

        if let Ok(Some(config_value)) = config {
            if let Ok(record) = config_value.as_record() {
                // Extract headers
                if let Some(headers_value) = record.get("headers") {
                    if let Ok(headers_record) = headers_value.as_record() {
                        for (k, v) in headers_record.iter() {
                            let header_value = match v {
                                Value::String { val, .. } => {
                                    crate::response::HeaderValue::Single(val.clone())
                                }
                                Value::List { vals, .. } => {
                                    let strings: Vec<String> = vals
                                        .iter()
                                        .filter_map(|v| v.as_str().ok())
                                        .map(|s| s.to_string())
                                        .collect();
                                    crate::response::HeaderValue::Multiple(strings)
                                }
                                _ => continue, // Skip non-string/non-list values
                            };
                            headers.insert(k.clone(), header_value);
                        }
                    }
                }

                // Extract preserve_host
                if let Some(preserve_host_value) = record.get("preserve_host") {
                    if let Ok(ph) = preserve_host_value.as_bool() {
                        preserve_host = ph;
                    }
                }

                // Extract strip_prefix
                if let Some(strip_prefix_value) = record.get("strip_prefix") {
                    if let Ok(prefix) = strip_prefix_value.as_str() {
                        strip_prefix = Some(prefix.to_string());
                    }
                }

                // Extract query
                if let Some(query_value) = record.get("query") {
                    if let Ok(query_record) = query_value.as_record() {
                        let mut query_map = HashMap::new();
                        for (k, v) in query_record.iter() {
                            if let Ok(v_str) = v.as_str() {
                                query_map.insert(k.clone(), v_str.to_string());
                            }
                        }
                        query = Some(query_map);
                    }
                }

                // Extract drop_response_headers: names of the backend's
                // response headers to leave out of the response
                if let Some(drop_value) = record.get("drop_response_headers") {
                    if let Ok(names) = drop_value.as_list() {
                        drop_response_headers = names
                            .iter()
                            .filter_map(|v| v.as_str().ok())
                            .map(|s| s.to_string())
                            .collect();
                    }
                }
            }
        }

        let response = Response {
            status: 200,
            headers: HashMap::new(),
            body_type: ResponseBodyType::ReverseProxy {
                target_url,
                headers,
                preserve_host,
                strip_prefix,
                request_body,
                query,
                drop_response_headers,
            },
        };

        RESPONSE_TX.with(|tx| -> Result<_, ShellError> {
            if let Some(tx) = tx.borrow_mut().take() {
                tx.send(response).map_err(|_| {
                    ShellError::Generic(GenericError::new(
                        "Failed to send response",
                        "Channel closed",
                        call.head,
                    ))
                })?;
            }
            Ok(())
        })?;

        Ok(PipelineData::Empty)
    }
}

#[derive(Clone)]
pub struct MjCommand {
    #[cfg(feature = "cross-stream")]
    store: Option<xs::store::Store>,
}

impl Default for MjCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl MjCommand {
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "cross-stream")]
            store: None,
        }
    }

    #[cfg(feature = "cross-stream")]
    pub fn with_store(store: xs::store::Store) -> Self {
        Self { store: Some(store) }
    }
}

impl Command for MjCommand {
    fn name(&self) -> &str {
        ".mj"
    }

    fn description(&self) -> &str {
        "Render a minijinja template with context from input"
    }

    fn signature(&self) -> Signature {
        Signature::build(".mj")
            .optional("file", SyntaxShape::String, "template file path")
            .named(
                "inline",
                SyntaxShape::String,
                "inline template string",
                Some('i'),
            )
            .named(
                "topic",
                SyntaxShape::String,
                "load template from a store topic",
                Some('t'),
            )
            .input_output_types(vec![(Type::Record(vec![].into()), Type::String)])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let file: Option<String> = call.opt(engine_state, stack, 0)?;
        let inline: Option<String> = call.get_flag(engine_state, stack, "inline")?;
        let topic: Option<String> = call.get_flag(engine_state, stack, "topic")?;

        let mode_count = file.is_some() as u8 + inline.is_some() as u8 + topic.is_some() as u8;
        if mode_count > 1 {
            return Err(ShellError::Generic(GenericError::new(
                "Cannot combine file, --inline, and --topic",
                "use exactly one of: file path, --inline, or --topic",
                head,
            )));
        }
        if mode_count == 0 {
            return Err(ShellError::Generic(GenericError::new(
                "No template specified",
                "provide a file path, --inline, or --topic",
                head,
            )));
        }

        // Get context from input
        let context = match input {
            PipelineData::Value(val, _) => nu_value_to_minijinja(&val),
            PipelineData::Empty => minijinja::Value::from(()),
            _ => {
                return Err(ShellError::TypeMismatch {
                    err_message: "expected record input".into(),
                    span: head,
                });
            }
        };

        // Set up environment and get template
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| AutoEscape::Html);
        let tmpl = if let Some(ref path) = file {
            // File mode: resolve from filesystem only
            let path = std::path::Path::new(path);
            let abs_path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir().unwrap_or_default().join(path)
            };
            if let Some(parent) = abs_path.parent() {
                env.set_loader(path_loader(parent));
            }
            let name = abs_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("template");
            env.get_template(name).map_err(|e| {
                ShellError::Generic(GenericError::new(
                    format!("Template error: {e}"),
                    e.to_string(),
                    head,
                ))
            })?
        } else if let Some(ref topic_name) = topic {
            // Topic mode: resolve from store only
            #[cfg(feature = "cross-stream")]
            {
                let store = self.store.as_ref().ok_or_else(|| {
                    ShellError::Generic(GenericError::new(
                        "--topic requires --store",
                        "server must be started with --store to use --topic",
                        head,
                    ))
                })?;
                let source = load_topic_content(store, topic_name).ok_or_else(|| {
                    ShellError::Generic(GenericError::new(
                        format!("Topic not found: {topic_name}"),
                        "no content in store for this topic",
                        head,
                    ))
                })?;
                let topic_store = store.clone();
                env.set_loader(move |name: &str| Ok(load_topic_content(&topic_store, name)));
                env.add_template_owned(topic_name.clone(), source)
                    .map_err(|e| {
                        ShellError::Generic(GenericError::new(
                            format!("Template parse error: {e}"),
                            e.to_string(),
                            head,
                        ))
                    })?;
                env.get_template(topic_name).map_err(|e| {
                    ShellError::Generic(GenericError::new(
                        format!("Template error: {e}"),
                        e.to_string(),
                        head,
                    ))
                })?
            }
            #[cfg(not(feature = "cross-stream"))]
            {
                let _ = topic_name;
                return Err(ShellError::Generic(GenericError::new(
                    "--topic requires cross-stream feature",
                    "built without store support",
                    head,
                )));
            }
        } else {
            // Inline mode: self-contained, no loader
            let source = inline.unwrap();
            env.add_template_owned("template".to_string(), source)
                .map_err(|e| {
                    ShellError::Generic(GenericError::new(
                        format!("Template parse error: {e}"),
                        e.to_string(),
                        head,
                    ))
                })?;
            env.get_template("template").map_err(|e| {
                ShellError::Generic(GenericError::new(
                    format!("Failed to get template: {e}"),
                    e.to_string(),
                    head,
                ))
            })?
        };

        let rendered = tmpl.render(&context).map_err(|e| {
            ShellError::Generic(GenericError::new(
                format!("Template render error: {e}"),
                e.to_string(),
                head,
            ))
        })?;

        Ok(Value::string(rendered, head).into_pipeline_data())
    }
}

/// Convert a nu_protocol::Value to a minijinja::Value via serde_json
fn nu_value_to_minijinja(val: &Value) -> minijinja::Value {
    let json = value_to_json(val, &Config::default()).unwrap_or(serde_json::Value::Null);
    minijinja::Value::from_serialize(&json)
}

// === .mj compile ===

#[derive(Clone)]
pub struct MjCompileCommand {
    #[cfg(feature = "cross-stream")]
    store: Option<xs::store::Store>,
}

impl Default for MjCompileCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl MjCompileCommand {
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "cross-stream")]
            store: None,
        }
    }

    #[cfg(feature = "cross-stream")]
    pub fn with_store(store: xs::store::Store) -> Self {
        Self { store: Some(store) }
    }
}

impl Command for MjCompileCommand {
    fn name(&self) -> &str {
        ".mj compile"
    }

    fn description(&self) -> &str {
        "Compile a minijinja template, returning a reusable compiled template"
    }

    fn signature(&self) -> Signature {
        Signature::build(".mj compile")
            .optional("file", SyntaxShape::String, "template file path")
            .named(
                "inline",
                SyntaxShape::Any,
                "inline template (string or {__html: string})",
                Some('i'),
            )
            .named(
                "topic",
                SyntaxShape::String,
                "load template from a store topic",
                Some('t'),
            )
            .input_output_types(vec![(
                Type::Nothing,
                Type::Custom("CompiledTemplate".into()),
            )])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let file: Option<String> = call.opt(engine_state, stack, 0)?;
        let inline: Option<Value> = call.get_flag(engine_state, stack, "inline")?;
        let topic: Option<String> = call.get_flag(engine_state, stack, "topic")?;

        // Extract template string from --inline value (string or {__html: string})
        let inline_str: Option<String> = match &inline {
            None => None,
            Some(val) => match val {
                Value::String { val, .. } => Some(val.clone()),
                Value::Record { val, .. } => {
                    if let Some(html_val) = val.get("__html") {
                        match html_val {
                            Value::String { val, .. } => Some(val.clone()),
                            _ => {
                                return Err(ShellError::Generic(GenericError::new(
                                    "__html must be a string",
                                    "expected string value",
                                    head,
                                )));
                            }
                        }
                    } else {
                        return Err(ShellError::Generic(GenericError::new(
                            "Record must have __html field",
                            "expected {__html: string}",
                            head,
                        )));
                    }
                }
                _ => {
                    return Err(ShellError::Generic(GenericError::new(
                        "--inline must be string or {__html: string}",
                        "invalid type",
                        head,
                    )));
                }
            },
        };

        let mode_count = file.is_some() as u8 + inline_str.is_some() as u8 + topic.is_some() as u8;
        if mode_count > 1 {
            return Err(ShellError::Generic(GenericError::new(
                "Cannot combine file, --inline, and --topic",
                "use exactly one of: file path, --inline, or --topic",
                head,
            )));
        }
        if mode_count == 0 {
            return Err(ShellError::Generic(GenericError::new(
                "No template specified",
                "provide a file path, --inline, or --topic",
                head,
            )));
        }

        let hash = if let Some(ref path) = file {
            // File mode: filesystem only
            let path = std::path::Path::new(path);
            let abs_path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir().unwrap_or_default().join(path)
            };
            let base_dir = abs_path.parent().unwrap_or(&abs_path).to_path_buf();
            let source = std::fs::read_to_string(&abs_path).map_err(|e| {
                ShellError::Generic(GenericError::new(
                    format!("Failed to read template file: {e}"),
                    "could not read file",
                    head,
                ))
            })?;
            compile_template(&source, &base_dir)
        } else if let Some(ref topic_name) = topic {
            // Topic mode: store only
            #[cfg(feature = "cross-stream")]
            {
                let store = self.store.as_ref().ok_or_else(|| {
                    ShellError::Generic(GenericError::new(
                        "--topic requires --store",
                        "server must be started with --store to use --topic",
                        head,
                    ))
                })?;
                let source = load_topic_content(store, topic_name).ok_or_else(|| {
                    ShellError::Generic(GenericError::new(
                        format!("Topic not found: {topic_name}"),
                        "no content in store for this topic",
                        head,
                    ))
                })?;
                let topic_store = store.clone();
                // Use a synthetic base_dir for cache key uniqueness
                let base_dir = std::path::PathBuf::from(format!("__topic__/{topic_name}"));
                compile_template_with_loader(&source, &base_dir, move |name: &str| {
                    Ok(load_topic_content(&topic_store, name))
                })
            }
            #[cfg(not(feature = "cross-stream"))]
            {
                let _ = topic_name;
                return Err(ShellError::Generic(GenericError::new(
                    "--topic requires cross-stream feature",
                    "built without store support",
                    head,
                )));
            }
        } else {
            // Inline mode: self-contained, no loader
            let source = inline_str.unwrap();
            let base_dir = std::path::PathBuf::from("__inline__");
            compile_template_with_loader(&source, &base_dir, |_| Ok(None))
        };

        let hash = hash.map_err(|e| {
            ShellError::Generic(GenericError::new(
                format!("Template compile error: {e}"),
                e.to_string(),
                head,
            ))
        })?;

        Ok(Value::custom(Box::new(CompiledTemplate { hash }), head).into_pipeline_data())
    }
}

// === .mj render ===

#[derive(Clone)]
pub struct MjRenderCommand;

impl Default for MjRenderCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl MjRenderCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for MjRenderCommand {
    fn name(&self) -> &str {
        ".mj render"
    }

    fn description(&self) -> &str {
        "Render a compiled minijinja template with context from input"
    }

    fn signature(&self) -> Signature {
        Signature::build(".mj render")
            .required(
                "template",
                SyntaxShape::Any,
                "compiled template from '.mj compile'",
            )
            .input_output_types(vec![(Type::Record(vec![].into()), Type::String)])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let template_val: Value = call.req(engine_state, stack, 0)?;

        // Extract CompiledTemplate from the value
        let compiled = match template_val {
            Value::Custom { val, .. } => val
                .as_any()
                .downcast_ref::<CompiledTemplate>()
                .ok_or_else(|| ShellError::TypeMismatch {
                    err_message: "expected CompiledTemplate".into(),
                    span: head,
                })?
                .clone(),
            _ => {
                return Err(ShellError::TypeMismatch {
                    err_message: "expected CompiledTemplate from '.mj compile'".into(),
                    span: head,
                });
            }
        };

        // Get context from input
        let context = match input {
            PipelineData::Value(val, _) => nu_value_to_minijinja(&val),
            PipelineData::Empty => minijinja::Value::from(()),
            _ => {
                return Err(ShellError::TypeMismatch {
                    err_message: "expected record input".into(),
                    span: head,
                });
            }
        };

        // Render template
        let rendered = compiled.render(&context).map_err(|e| {
            ShellError::Generic(GenericError::new(
                format!("Template render error: {e}"),
                e.to_string(),
                head,
            ))
        })?;

        Ok(Value::string(rendered, head).into_pipeline_data())
    }
}

// === Syntax Highlighting ===

struct SyntaxHighlighter {
    syntax_set: SyntaxSet,
}

impl SyntaxHighlighter {
    fn new() -> Self {
        const SYNTAX_SET: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/syntax_set.bin"));
        let syntax_set = syntect::dumps::from_binary(SYNTAX_SET);
        Self { syntax_set }
    }

    fn highlight(&self, code: &str, lang: Option<&str>) -> String {
        let syntax = match lang {
            Some(lang) => self
                .syntax_set
                .find_syntax_by_token(lang)
                .or_else(|| self.syntax_set.find_syntax_by_extension(lang)),
            None => None,
        }
        .unwrap_or_else(|| self.syntax_set.find_syntax_plain_text());

        let mut html_generator = ClassedHTMLGenerator::new_with_class_style(
            syntax,
            &self.syntax_set,
            ClassStyle::Spaced,
        );

        for line in LinesWithEndings::from(code) {
            let _ = html_generator.parse_html_for_line_which_includes_newline(line);
        }

        html_generator.finalize()
    }

    fn list_syntaxes(&self) -> Vec<(String, Vec<String>)> {
        self.syntax_set
            .syntaxes()
            .iter()
            .map(|s| (s.name.clone(), s.file_extensions.clone()))
            .collect()
    }
}

static HIGHLIGHTER: OnceLock<SyntaxHighlighter> = OnceLock::new();

fn get_highlighter() -> &'static SyntaxHighlighter {
    HIGHLIGHTER.get_or_init(SyntaxHighlighter::new)
}

// === .highlight command ===

#[derive(Clone)]
pub struct HighlightCommand;

impl Default for HighlightCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl HighlightCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for HighlightCommand {
    fn name(&self) -> &str {
        ".highlight"
    }

    fn description(&self) -> &str {
        "Syntax highlight code, outputting HTML with CSS classes"
    }

    fn signature(&self) -> Signature {
        Signature::build(".highlight")
            .required("lang", SyntaxShape::String, "language for highlighting")
            .input_output_types(vec![(Type::String, Type::record())])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let lang: String = call.req(engine_state, stack, 0)?;

        let code = match input {
            PipelineData::Value(Value::String { val, .. }, _) => val,
            PipelineData::ByteStream(stream, _) => stream.into_string()?,
            _ => {
                return Err(ShellError::TypeMismatch {
                    err_message: "expected string input".into(),
                    span: head,
                });
            }
        };

        let highlighter = get_highlighter();
        let html = highlighter.highlight(&code, Some(&lang));

        Ok(Value::record(
            nu_protocol::record! {
                "__html" => Value::string(html, head),
            },
            head,
        )
        .into_pipeline_data())
    }
}

// === .highlight theme command ===

#[derive(Clone)]
pub struct HighlightThemeCommand;

impl Default for HighlightThemeCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl HighlightThemeCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for HighlightThemeCommand {
    fn name(&self) -> &str {
        ".highlight theme"
    }

    fn description(&self) -> &str {
        "List available themes or get CSS for a specific theme"
    }

    fn signature(&self) -> Signature {
        Signature::build(".highlight theme")
            .optional("name", SyntaxShape::String, "theme name (omit to list all)")
            .input_output_types(vec![
                (Type::Nothing, Type::List(Box::new(Type::String))),
                (Type::Nothing, Type::String),
            ])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let name: Option<String> = call.opt(engine_state, stack, 0)?;

        let assets = syntect_assets::assets::HighlightingAssets::from_binary();

        match name {
            None => {
                let themes: Vec<Value> = assets.themes().map(|t| Value::string(t, head)).collect();
                Ok(Value::list(themes, head).into_pipeline_data())
            }
            Some(theme_name) => {
                let theme = assets.get_theme(&theme_name);
                let css = syntect::html::css_for_theme_with_class_style(theme, ClassStyle::Spaced)
                    .map_err(|e| {
                        ShellError::Generic(GenericError::new(
                            format!("Failed to generate CSS: {e}"),
                            e.to_string(),
                            head,
                        ))
                    })?;
                Ok(Value::string(css, head).into_pipeline_data())
            }
        }
    }
}

// === .highlight lang command ===

#[derive(Clone)]
pub struct HighlightLangCommand;

impl Default for HighlightLangCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl HighlightLangCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for HighlightLangCommand {
    fn name(&self) -> &str {
        ".highlight lang"
    }

    fn description(&self) -> &str {
        "List available languages for syntax highlighting"
    }

    fn signature(&self) -> Signature {
        Signature::build(".highlight lang")
            .input_output_types(vec![(Type::Nothing, Type::List(Box::new(Type::record())))])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        _engine_state: &EngineState,
        _stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let highlighter = get_highlighter();
        let langs: Vec<Value> = highlighter
            .list_syntaxes()
            .into_iter()
            .map(|(name, exts)| {
                Value::record(
                    nu_protocol::record! {
                        "name" => Value::string(name, head),
                        "extensions" => Value::list(
                            exts.into_iter().map(|e| Value::string(e, head)).collect(),
                            head
                        ),
                    },
                    head,
                )
            })
            .collect();
        Ok(Value::list(langs, head).into_pipeline_data())
    }
}

// === .md command ===

use pulldown_cmark::{
    html, CodeBlockKind, CowStr, Event, LinkType, Parser as MarkdownParser, Tag, TagEnd,
    TextMergeStream,
};

/// GitHub Flavored Markdown's autolinks: an address in text that starts with
/// `www.`, `http://` or `https://`, or an email address, becomes a link.
/// Text inside a link, an image or a code block is left alone, and inline
/// code never arrives as text. The parser splits text at characters that
/// could start emphasis, such as `_`, so the caller merges it first with
/// `TextMergeStream`.
fn autolink<'a>(events: impl Iterator<Item = Event<'a>>) -> impl Iterator<Item = Event<'a>> {
    let mut finder = linkify::LinkFinder::new();
    finder.url_must_have_scheme(false);
    let mut inside = 0usize;
    events.flat_map(move |event| {
        match &event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => inside += 1,
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => {
                inside = inside.saturating_sub(1)
            }
            // a link written as raw HTML
            Event::InlineHtml(h) | Event::Html(h) => {
                let h = h.trim_start().to_ascii_lowercase();
                if h.starts_with("<a ") || h.starts_with("<a>") {
                    inside += 1
                } else if h.starts_with("</a") {
                    inside = inside.saturating_sub(1)
                }
            }
            _ => {}
        }
        let text = match &event {
            Event::Text(text) if inside == 0 => text,
            _ => return vec![event],
        };
        let mut out = Vec::new();
        for span in finder.spans(text) {
            let s = span.as_str().to_string();
            // Without a scheme the finder also takes names such as
            // `README.md`; GFM links only those that start with `www.`.
            let lower = s.to_ascii_lowercase();
            let url = match span.kind() {
                Some(linkify::LinkKind::Email) => format!("mailto:{s}"),
                Some(_) if lower.starts_with("www.") => format!("http://{s}"),
                Some(_) if lower.starts_with("http://") || lower.starts_with("https://") => {
                    s.clone()
                }
                _ => {
                    out.push(Event::Text(CowStr::from(s)));
                    continue;
                }
            };
            out.push(Event::Start(Tag::Link {
                link_type: LinkType::Autolink,
                dest_url: url.into(),
                title: "".into(),
                id: "".into(),
            }));
            out.push(Event::Text(s.into()));
            out.push(Event::End(TagEnd::Link));
        }
        out
    })
}

#[derive(Clone)]
pub struct MdCommand;

impl Default for MdCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl MdCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for MdCommand {
    fn name(&self) -> &str {
        ".md"
    }

    fn description(&self) -> &str {
        "Convert Markdown to HTML with syntax-highlighted code blocks"
    }

    fn signature(&self) -> Signature {
        Signature::build(".md")
            .input_output_types(vec![
                (Type::String, Type::record()),
                (Type::record(), Type::record()),
            ])
            .category(Category::Custom("http".into()))
    }

    fn run(
        &self,
        _engine_state: &EngineState,
        _stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;

        // Determine if input is trusted ({__html: ...}) or untrusted (plain string)
        let (markdown, trusted) = match input.into_value(head)? {
            Value::String { val, .. } => (val, false),
            Value::Record { val, .. } => {
                if let Some(html_val) = val.get("__html") {
                    (html_val.as_str()?.to_string(), true)
                } else {
                    return Err(ShellError::TypeMismatch {
                        err_message: "expected string or {__html: ...}".into(),
                        span: head,
                    });
                }
            }
            other => {
                return Err(ShellError::TypeMismatch {
                    err_message: format!(
                        "expected string or {{__html: ...}}, got {}",
                        other.get_type()
                    ),
                    span: head,
                });
            }
        };

        let highlighter = get_highlighter();

        let mut in_code_block = false;
        let mut current_code = String::new();
        let mut current_lang: Option<String> = None;

        let mut options = pulldown_cmark::Options::empty();
        options.insert(pulldown_cmark::Options::ENABLE_TABLES);
        options.insert(pulldown_cmark::Options::ENABLE_STRIKETHROUGH);
        options.insert(pulldown_cmark::Options::ENABLE_TASKLISTS);
        options.insert(pulldown_cmark::Options::ENABLE_FOOTNOTES);
        options.insert(pulldown_cmark::Options::ENABLE_HEADING_ATTRIBUTES);
        options.insert(pulldown_cmark::Options::ENABLE_GFM);
        options.insert(pulldown_cmark::Options::ENABLE_DEFINITION_LIST);
        let events = autolink(TextMergeStream::new(MarkdownParser::new_ext(
            &markdown, options,
        )));
        let parser = events.map(|event| match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block = true;
                current_code.clear();
                current_lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let lang = info.split_whitespace().next().unwrap_or("");
                        if lang.is_empty() {
                            None
                        } else {
                            Some(lang.to_string())
                        }
                    }
                    CodeBlockKind::Indented => None,
                };
                Event::Text("".into())
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                let highlighted = highlighter.highlight(&current_code, current_lang.as_deref());
                let mut html_out = String::new();
                html_out.push_str("<pre><code");
                if let Some(lang) = &current_lang {
                    let lang = v_htmlescape::escape(lang);
                    html_out.push_str(&format!(" class=\"language-{lang}\""));
                }
                html_out.push('>');
                html_out.push_str(&highlighted);
                html_out.push_str("</code></pre>");
                Event::Html(html_out.into())
            }
            Event::Text(text) => {
                if in_code_block {
                    current_code.push_str(&text);
                    Event::Text("".into())
                } else {
                    Event::Text(text)
                }
            }
            // Escape raw HTML if input is untrusted
            Event::Html(html) => {
                if trusted {
                    Event::Html(html)
                } else {
                    Event::Text(html) // push_html escapes Text
                }
            }
            Event::InlineHtml(html) => {
                if trusted {
                    Event::InlineHtml(html)
                } else {
                    Event::Text(html)
                }
            }
            e => e,
        });

        let mut html_output = String::new();
        html::push_html(&mut html_output, parser);

        Ok(Value::record(
            nu_protocol::record! {
                "__html" => Value::string(html_output, head),
            },
            head,
        )
        .into_pipeline_data())
    }
}

// === .print command ===

#[derive(Clone)]
pub struct PrintCommand;

impl Default for PrintCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl PrintCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for PrintCommand {
    fn name(&self) -> &str {
        "print"
    }

    fn description(&self) -> &str {
        "Print the given values to the http-nu logging system."
    }

    fn extra_description(&self) -> &str {
        r#"This command outputs to http-nu's logging system rather than stdout/stderr.
Messages appear in both human-readable and JSONL output modes.

`print` may be used inside blocks of code (e.g.: hooks) to display text during execution without interfering with the pipeline."#
    }

    fn search_terms(&self) -> Vec<&str> {
        vec!["display"]
    }

    fn signature(&self) -> Signature {
        Signature::build("print")
            .input_output_types(vec![
                (Type::Nothing, Type::Nothing),
                (Type::Any, Type::Nothing),
            ])
            .allow_variants_without_examples(true)
            .rest("rest", SyntaxShape::Any, "the values to print")
            .switch(
                "no-newline",
                "print without inserting a newline for the line ending",
                Some('n'),
            )
            .switch("stderr", "print to stderr instead of stdout", Some('e'))
            .switch(
                "raw",
                "print without formatting (including binary data)",
                Some('r'),
            )
            .category(Category::Strings)
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let args: Vec<Value> = call.rest(engine_state, stack, 0)?;
        let no_newline = call.has_flag(engine_state, stack, "no-newline")?;
        let config = stack.get_config(engine_state);

        let format_value = |val: &Value| -> String { val.to_expanded_string(" ", &config) };

        if !args.is_empty() {
            let messages: Vec<String> = args.iter().map(format_value).collect();
            let message = if no_newline {
                messages.join("")
            } else {
                messages.join("\n")
            };
            log_print(&message);
        } else if !input.is_nothing() {
            let message = match input {
                PipelineData::Value(val, _) => format_value(&val),
                PipelineData::ListStream(stream, _) => {
                    let vals: Vec<String> = stream.into_iter().map(|v| format_value(&v)).collect();
                    vals.join("\n")
                }
                PipelineData::ByteStream(stream, _) => stream.into_string()?,
                PipelineData::Empty => String::new(),
            };
            if !message.is_empty() {
                log_print(&message);
            }
        }

        Ok(PipelineData::empty())
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                description: "Print 'hello world'",
                example: r#"print "hello world""#,
                result: None,
            },
            Example {
                description: "Print the sum of 2 and 3",
                example: r#"print (2 + 3)"#,
                result: None,
            },
        ]
    }
}

// === .run: parse, compile, and evaluate a nushell pipeline string in a sandbox ===

#[derive(Clone)]
pub struct RunNuCommand;

impl Default for RunNuCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl RunNuCommand {
    pub fn new() -> Self {
        Self
    }
}

impl Command for RunNuCommand {
    fn name(&self) -> &str {
        ".run"
    }

    fn description(&self) -> &str {
        "Parse, compile, and evaluate a nushell pipeline string in a sandboxed engine state."
    }

    fn extra_description(&self) -> &str {
        r#"The submitted script is parsed and compiled against a clone of the current engine state.
Any defs, lets, or modules introduced by the script live only for the duration of the call --
they do not leak back into the calling engine. Pipeline input is forwarded to the script as `$in`;
the caller's local bindings and environment are not visible inside the sandbox."#
    }

    fn signature(&self) -> Signature {
        Signature::build(".run")
            .input_output_types(vec![(Type::Any, Type::Any)])
            .required("script", SyntaxShape::String, "nushell source to evaluate")
            .category(Category::Experimental)
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        use nu_engine::eval_block_with_early_return;
        use nu_parser::parse;
        use nu_protocol::{debugger::WithoutDebug, engine::StateWorkingSet, format_cli_error};

        let script: String = call.req(engine_state, stack, 0)?;

        let mut ws = StateWorkingSet::new(engine_state);
        let block = parse(&mut ws, Some("<.run>"), script.as_bytes(), false);

        if !ws.parse_errors.is_empty() {
            let mut combined = String::new();
            for err in &ws.parse_errors {
                let se = ShellError::Generic(GenericError::new(
                    "Parse error",
                    format!("{err}"),
                    err.span(),
                ));
                combined.push_str(&format_cli_error(None, &ws, &se, None));
                combined.push('\n');
            }
            let plain = nu_utils::strip_ansi_string_likely(combined);
            return Err(ShellError::Generic(GenericError::new_internal(plain, "")));
        }
        if !ws.compile_errors.is_empty() {
            let mut combined = String::new();
            for err in &ws.compile_errors {
                let se = ShellError::Generic(GenericError::new_internal(
                    format!("Compile error {err}"),
                    "",
                ));
                combined.push_str(&format_cli_error(None, &ws, &se, None));
                combined.push('\n');
            }
            let plain = nu_utils::strip_ansi_string_likely(combined);
            return Err(ShellError::Generic(GenericError::new_internal(plain, "")));
        }

        let mut sandbox = engine_state.clone();
        sandbox.merge_delta(ws.render())?;

        let mut sub_stack = Stack::new();
        eval_block_with_early_return::<WithoutDebug>(&sandbox, &mut sub_stack, &block, input)
            .map(|exec| exec.body)
    }
}

// === .bus pub / .bus sub: ephemeral local pub/sub ===

#[derive(Clone)]
pub struct BusPubCommand {
    bus: Arc<Bus>,
}

impl BusPubCommand {
    pub fn new(bus: Arc<Bus>) -> Self {
        Self { bus }
    }
}

impl Command for BusPubCommand {
    fn name(&self) -> &str {
        ".bus pub"
    }

    fn description(&self) -> &str {
        "Publish a value to an ephemeral in-process topic."
    }

    fn signature(&self) -> Signature {
        Signature::build(".bus pub")
            .input_output_types(vec![(Type::Any, Type::Nothing)])
            .required("topic", SyntaxShape::String, "topic to publish to")
            .category(Category::Experimental)
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let topic: String = call.req(engine_state, stack, 0)?;
        let value = input.into_value(call.head)?;
        self.bus.publish(topic, value);
        Ok(PipelineData::empty())
    }
}

#[derive(Clone)]
pub struct BusSubCommand {
    bus: Arc<Bus>,
}

impl BusSubCommand {
    pub fn new(bus: Arc<Bus>) -> Self {
        Self { bus }
    }
}

impl Command for BusSubCommand {
    fn name(&self) -> &str {
        ".bus sub"
    }

    fn description(&self) -> &str {
        "Subscribe to ephemeral in-process topics; yields {topic, value} records."
    }

    fn extra_description(&self) -> &str {
        r#"With no argument, yields every published event. With a glob pattern (e.g. "tab-abc.*"),
yields only events whose topic matches. `*` matches any run of characters including dots."#
    }

    fn signature(&self) -> Signature {
        Signature::build(".bus sub")
            .input_output_types(vec![(Type::Nothing, Type::Any)])
            .optional(
                "pattern",
                SyntaxShape::String,
                "glob pattern; omit for all topics",
            )
            .category(Category::Experimental)
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        use nu_protocol::{record, ListStream, Signals};

        let pattern: Option<String> = call.opt(engine_state, stack, 0)?;
        let span = call.head;
        let signals = engine_state.signals().clone();

        let mut sub = self.bus.subscribe(pattern);

        // Wait on the subscription from the stream's own thread, in 100ms
        // slices, checking for interruption between them. No helper thread:
        // one parked in recv() outlives its request until the next matching
        // publish, and a multi-thread runtime per subscriber costs a worker
        // per core. recv() on a broadcast receiver is cancel safe, so timing
        // it out loses nothing. When the stream is dropped, so is `sub`.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|e| {
                ShellError::Generic(GenericError::new(
                    "Failed to subscribe",
                    e.to_string(),
                    span,
                ))
            })?;

        let stream = ListStream::new(
            std::iter::from_fn(move || {
                use std::time::Duration;
                loop {
                    if signals.interrupted() {
                        return None;
                    }
                    // the timer must be created inside the runtime
                    let next = rt.block_on(async {
                        tokio::time::timeout(Duration::from_millis(100), sub.recv()).await
                    });
                    match next {
                        Ok(Some(ev)) => {
                            let rec = record! {
                                "topic" => Value::string(ev.topic, span),
                                "value" => ev.value,
                            };
                            return Some(Value::record(rec, span));
                        }
                        // lagged or closed: end the stream, the client reconnects
                        Ok(None) => return None,
                        Err(_elapsed) => continue,
                    }
                }
            }),
            span,
            Signals::empty(),
        );

        Ok(PipelineData::ListStream(stream, None))
    }
}

#[cfg(test)]
mod tests {
    use super::event_to_string;
    use nu_protocol::{record, Config, Value};

    // Regression: a `comment` field emits an SSE comment line (`: text`).
    #[test]
    fn comment_only_emits_sse_comment() {
        let rec = Value::test_record(record! { "comment" => Value::test_string("hb") });
        assert_eq!(
            event_to_string(&Config::default(), rec).unwrap(),
            ": hb\n\n"
        );
    }

    // The comment line precedes the data line, matching field order.
    #[test]
    fn comment_precedes_data() {
        let rec = Value::test_record(record! {
            "comment" => Value::test_string("hb"),
            "data" => Value::test_string("x"),
        });
        assert_eq!(
            event_to_string(&Config::default(), rec).unwrap(),
            ": hb\ndata: x\n\n"
        );
    }
}
