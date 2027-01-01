use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Arc};

use tokio_util::sync::CancellationToken;

use nu_cli::{add_cli_context, gather_parent_env_vars};
use nu_cmd_lang::create_default_context;
use nu_command::add_shell_command_context;
use nu_engine::eval_block_with_early_return;
use nu_parser::parse;
use nu_plugin_engine::{GetPlugin, PluginDeclaration};
use nu_protocol::engine::Command;
use nu_protocol::format_cli_error;
use nu_protocol::{
    debugger::WithoutDebug,
    engine::{Closure, EngineState, Redirection, Stack, StateWorkingSet},
    shell_error::generic::GenericError,
    OutDest, PipelineData, PluginIdentity, RegisteredPlugin, ShellError, Signals, Span, Type,
    Value,
};

use crate::bus::Bus;
use crate::commands::{
    BusPubCommand, BusSubCommand, HighlightCommand, HighlightLangCommand, HighlightThemeCommand,
    MdCommand, MjCommand, MjCompileCommand, MjRenderCommand, PrintCommand, ReverseProxyCommand,
    RunNuCommand, StaticCommand, StaticHrefCommand, ToSse,
};
use crate::logging::log_error;
use crate::stdlib::load_http_nu_stdlib;
use crate::Error;

/// CLI options exposed to scripts as the `$HTTP_NU` const
#[derive(Clone, Default)]
pub struct HttpNuOptions {
    pub dev: bool,
    pub datastar: bool,
    pub datastar_rocket: bool,
    pub watch: bool,
    pub store: Option<String>,
    pub topic: Option<String>,
    pub expose: Option<String>,
    pub tls: Option<String>,
    pub services: bool,
}

#[derive(Clone)]
pub struct Engine {
    pub state: EngineState,
    pub closure: Option<Closure>,
    /// Local in-process pub/sub bus for ephemeral UI events
    pub bus: Arc<Bus>,
    /// Cancellation token for SSE streams. Every request holds the Arc, and only
    /// an SSE stream clones the token, as that takes a lock all clones share.
    pub sse_cancel_token: Arc<CancellationToken>,
}

impl Engine {
    pub fn new() -> Result<Self, Error> {
        let mut engine_state = create_default_context();

        engine_state = add_shell_command_context(engine_state);
        engine_state = add_cli_context(engine_state);
        engine_state = nu_cmd_extra::extra::add_extra_command_context(engine_state);
        engine_state = nu_cmd_plugin::add_plugin_command_context(engine_state);

        load_http_nu_stdlib(&mut engine_state)?;
        nu_std::load_standard_library(&mut engine_state)?;

        let init_cwd = std::env::current_dir()?;
        gather_parent_env_vars(&mut engine_state, init_cwd.as_ref());

        // xs's `.append` stamps `$env.XS_APPEND_META` onto every frame, and xs
        // sets it per processor instance. One inherited from the parent (an
        // http-nu started from an xs service, or from a shell inside one)
        // would stamp that foreign identity on frames appended here. xs strips
        // it from its own engines for the same reason.
        let append_meta = nu_protocol::engine::EnvName::from("XS_APPEND_META".to_string());
        for vars in Arc::make_mut(&mut engine_state.env_vars).values_mut() {
            vars.remove(&append_meta);
        }

        Ok(Self {
            state: engine_state,
            closure: None,
            bus: Arc::new(Bus::new(64)),
            sse_cancel_token: Arc::new(CancellationToken::new()),
        })
    }

    /// Sets `$HTTP_NU` const with server configuration for stdlib modules
    pub fn set_http_nu_const(&mut self, options: &HttpNuOptions) -> Result<(), Error> {
        let span = Span::unknown();
        let opt_str = |v: &Option<String>| match v {
            Some(s) => Value::string(s, span),
            None => Value::nothing(span),
        };
        let record = Value::record(
            nu_protocol::record! {
                "dev" => Value::bool(options.dev, span),
                "datastar" => Value::bool(options.datastar, span),
                "datastar_rocket" => Value::bool(options.datastar_rocket, span),
                "watch" => Value::bool(options.watch, span),
                "store" => opt_str(&options.store),
                "topic" => opt_str(&options.topic),
                "expose" => opt_str(&options.expose),
                "tls" => opt_str(&options.tls),
                "services" => Value::bool(options.services, span),
            },
            span,
        );
        let mut working_set = StateWorkingSet::new(&self.state);
        let var_id = working_set.add_variable(b"$HTTP_NU".into(), span, Type::record(), false);
        working_set.set_variable_const_val(var_id, record);
        self.state.merge_delta(working_set.render())?;
        Ok(())
    }

    pub fn add_commands(&mut self, commands: Vec<Box<dyn Command>>) -> Result<(), Error> {
        let mut working_set = StateWorkingSet::new(&self.state);
        for command in commands {
            working_set.add_decl(command);
        }
        self.state.merge_delta(working_set.render())?;
        Ok(())
    }

    /// Register Nushell plugin binaries (`nu_plugin_*`) in one working set and
    /// one merge. Each plugin is spawned once to read its signatures, so a bad
    /// path or an incompatible plugin fails here, naming the path. Clones of
    /// this engine share one process per plugin.
    pub fn load_plugins(&mut self, paths: &[PathBuf]) -> Result<(), Error> {
        let mut working_set = StateWorkingSet::new(&self.state);
        for path in paths {
            let mut load = || -> Result<(), Error> {
                let filename = path.canonicalize()?;
                let identity = PluginIdentity::new(&filename, None)
                    .map_err(|_| "file name must start with nu_plugin_")?;
                let plugin =
                    nu_plugin_engine::add_plugin_to_working_set(&mut working_set, &identity)?;
                let interface = plugin.clone().get_plugin(None)?;
                plugin.set_metadata(Some(interface.get_metadata()?));
                for signature in interface.get_signature()? {
                    working_set
                        .add_decl(Box::new(PluginDeclaration::new(plugin.clone(), signature)));
                }
                Ok(())
            };
            load().map_err(|e| format!("failed to load plugin {}: {e}", path.display()))?;
        }
        self.state.merge_delta(working_set.render())?;
        Ok(())
    }

    pub fn parse_closure(&mut self, script: &str, file: Option<&Path>) -> Result<(), Error> {
        self.state.file = file.map(|p| p.to_path_buf());
        let fname = file.map(|p| p.to_string_lossy().into_owned());
        let mut working_set = StateWorkingSet::new(&self.state);
        let block = parse(&mut working_set, fname.as_deref(), script.as_bytes(), false);

        // Handle parse errors
        if let Some(err) = working_set.parse_errors.first() {
            let shell_error = ShellError::Generic(GenericError::new(
                "Parse error",
                format!("{err:?}"),
                err.span(),
            ));
            return Err(Error::from(format_cli_error(
                None,
                &working_set,
                &shell_error,
                None,
            )));
        }

        // Handle compile errors
        if let Some(err) = working_set.compile_errors.first() {
            let shell_error = ShellError::Generic(GenericError::new_internal(
                format!("Compile error {err}"),
                "",
            ));
            return Err(Error::from(format_cli_error(
                None,
                &working_set,
                &shell_error,
                None,
            )));
        }

        self.state.merge_delta(working_set.render())?;

        let mut stack = Stack::new();
        let result = eval_block_with_early_return::<WithoutDebug>(
            &self.state,
            &mut stack,
            &block,
            PipelineData::empty(),
        )
        .map_err(|err| {
            let working_set = StateWorkingSet::new(&self.state);
            Error::from(format_cli_error(None, &working_set, &err, None))
        })?;

        let closure = result
            .body
            .into_value(Span::unknown())
            .map_err(|err| {
                let working_set = StateWorkingSet::new(&self.state);
                Error::from(format_cli_error(None, &working_set, &err, None))
            })?
            .into_closure()
            .map_err(|err| {
                let working_set = StateWorkingSet::new(&self.state);
                Error::from(format_cli_error(None, &working_set, &err, None))
            })?;

        // Verify closure accepts exactly one argument
        let block = self.state.get_block(closure.block_id);
        if block.signature.required_positional.len() != 1 {
            return Err(format!(
                "Closure must accept exactly one request argument, found {}",
                block.signature.required_positional.len()
            )
            .into());
        }

        self.state.merge_env(&mut stack)?;

        self.closure = Some(closure);
        Ok(())
    }

    /// Sets the interrupt signal for the engine
    pub fn set_signals(&mut self, interrupt: Arc<AtomicBool>) {
        self.state.set_signals(Signals::new(interrupt));
    }

    /// Sets NU_LIB_DIRS const for module resolution
    pub fn set_lib_dirs(&mut self, paths: &[std::path::PathBuf]) -> Result<(), Error> {
        if paths.is_empty() {
            return Ok(());
        }
        let span = Span::unknown();
        let vals: Vec<Value> = paths
            .iter()
            .map(|p| Value::string(p.to_string_lossy(), span))
            .collect();

        let mut working_set = StateWorkingSet::new(&self.state);
        let var_id = working_set.add_variable(
            b"$NU_LIB_DIRS".into(),
            span,
            Type::List(Box::new(Type::String)),
            false,
        );
        working_set.set_variable_const_val(var_id, Value::list(vals, span));
        self.state.merge_delta(working_set.render())?;
        Ok(())
    }

    /// Evaluate a script string and return the result value
    pub fn eval(&mut self, script: &str, file: Option<&Path>) -> Result<Value, Error> {
        self.state.file = file.map(|p| p.to_path_buf());
        let fname = file.map(|p| p.to_string_lossy().into_owned());
        let mut working_set = StateWorkingSet::new(&self.state);
        let block = parse(&mut working_set, fname.as_deref(), script.as_bytes(), false);

        if let Some(err) = working_set.parse_errors.first() {
            let shell_error = ShellError::Generic(GenericError::new(
                "Parse error",
                format!("{err:?}"),
                err.span(),
            ));
            return Err(Error::from(format_cli_error(
                None,
                &working_set,
                &shell_error,
                None,
            )));
        }

        if let Some(err) = working_set.compile_errors.first() {
            let shell_error = ShellError::Generic(GenericError::new_internal(
                format!("Compile error {err}"),
                "",
            ));
            return Err(Error::from(format_cli_error(
                None,
                &working_set,
                &shell_error,
                None,
            )));
        }

        // Clone engine state and merge the parsed block
        let mut engine_state = self.state.clone();
        engine_state.merge_delta(working_set.render())?;

        let mut stack = Stack::new();
        let result = eval_block_with_early_return::<WithoutDebug>(
            &engine_state,
            &mut stack,
            &block,
            PipelineData::empty(),
        )
        .map_err(|err| {
            let working_set = StateWorkingSet::new(&engine_state);
            Error::from(format_cli_error(None, &working_set, &err, None))
        })?;

        result.body.into_value(Span::unknown()).map_err(|err| {
            let working_set = StateWorkingSet::new(&engine_state);
            Error::from(format_cli_error(None, &working_set, &err, None))
        })
    }

    /// Run the parsed closure with input value and pipeline data
    pub fn run_closure(
        &self,
        input: Value,
        pipeline_data: PipelineData,
    ) -> Result<PipelineData, Error> {
        let closure = self.closure.as_ref().ok_or("Closure not parsed")?;

        let mut stack = Stack::new().captures_to_stack(closure.captures.clone());
        let mut stack =
            stack.push_redirection(Some(Redirection::Pipe(OutDest::PipeSeparate)), None);
        let block = self.state.get_block(closure.block_id);

        stack.add_var(
            block.signature.required_positional[0].var_id.unwrap(),
            input,
        );

        eval_block_with_early_return::<WithoutDebug>(&self.state, &mut stack, block, pipeline_data)
            .map(|exec_data| exec_data.body)
            .map_err(|err| {
                let working_set = StateWorkingSet::new(&self.state);
                Error::from(format_cli_error(None, &working_set, &err, None))
            })
    }

    /// Adds http-nu custom commands to the engine
    pub fn add_custom_commands(&mut self) -> Result<(), Error> {
        self.add_commands(vec![
            Box::new(ReverseProxyCommand::new()),
            Box::new(StaticCommand::new()),
            Box::new(StaticHrefCommand::new()),
            Box::new(ToSse {}),
            Box::new(MjCommand::new()),
            Box::new(MjCompileCommand::new()),
            Box::new(MjRenderCommand::new()),
            Box::new(HighlightCommand::new()),
            Box::new(HighlightThemeCommand::new()),
            Box::new(HighlightLangCommand::new()),
            Box::new(MdCommand::new()),
            Box::new(PrintCommand::new()),
            Box::new(RunNuCommand::new()),
            Box::new(BusPubCommand::new(self.bus.clone())),
            Box::new(BusSubCommand::new(self.bus.clone())),
        ])
    }

    /// Adds cross.stream store commands (.cat, .append, .cas, .last) to the engine
    #[cfg(feature = "cross-stream")]
    pub fn add_store_commands(&mut self, store: &xs::store::Store) -> Result<(), Error> {
        // Delegate to cross.stream's canonical command surface (core + read +
        // write) rather than maintaining our own list. That parallel list is
        // exactly what silently fell behind when xs added `.import` /
        // `.cas-post`; routing through xs's helpers keeps http-nu's eval and
        // handlers in lockstep with the store's own command set. We expose the
        // streaming readers (`--follow`) and a direct, untagged `.append`.
        //
        // The helpers take `xs::nu::Engine`, a newtype over EngineState, so
        // borrow our state into one for the duration and move it back.
        let mut xe = xs::nu::Engine {
            state: std::mem::replace(&mut self.state, EngineState::new()),
        };
        let res = xs::nu::add_core_commands(&mut xe, store)
            .and_then(|()| xs::nu::add_read_commands(&mut xe, store))
            .and_then(|()| xs::nu::add_write_commands(&mut xe, store, xs::nu::AppendMode::Direct));
        self.state = xe.state;
        res.map_err(|e| Error::from(e.to_string()))
    }

    /// Re-registers .mj commands with store access for stream-backed template loading
    #[cfg(feature = "cross-stream")]
    pub fn add_store_mj_commands(&mut self, store: &xs::store::Store) -> Result<(), Error> {
        self.add_commands(vec![
            Box::new(MjCommand::with_store(store.clone())),
            Box::new(MjCompileCommand::with_store(store.clone())),
        ])
    }

    /// Add http-nu's `.mj` (store-backed), `.md`, and highlight commands to this
    /// engine, to use as an xs processor base via `Store::with_base_engine` so
    /// actors, services, and actions can use them. See xs ADR 0007.
    #[cfg(feature = "cross-stream")]
    pub fn add_processor_commands(&mut self, store: &xs::store::Store) -> Result<(), Error> {
        self.add_commands(vec![
            Box::new(MjCommand::with_store(store.clone())),
            Box::new(MjCompileCommand::with_store(store.clone())),
            Box::new(MjRenderCommand::new()),
            Box::new(MdCommand::new()),
            Box::new(HighlightCommand::new()),
            Box::new(HighlightThemeCommand::new()),
            Box::new(HighlightLangCommand::new()),
        ])
    }
}

/// Runs `f`, which may evaluate Nushell, without stalling the tokio runtime.
///
/// xs's `.cat` and `.last` park the calling thread on `blocking_recv`, which
/// panics on a runtime worker. Scripts are loaded from async context (startup,
/// hot reload, `eval`), and a script's top level can call either command, so
/// on a multi-threaded runtime `f` runs via `block_in_place`. Elsewhere (plain
/// threads, handler workers, current-thread runtimes) it runs directly.
pub fn off_runtime<R>(f: impl FnOnce() -> R) -> R {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

/// Creates an engine from a script by cloning a base engine and parsing the closure.
/// On error, prints to stderr and emits JSON to stdout, returning None.
pub fn script_to_engine(base: &Engine, script: &str, file: Option<&Path>) -> Option<Engine> {
    let mut engine = base.clone();
    // Fresh cancellation token for this engine instance
    engine.sse_cancel_token = Arc::new(CancellationToken::new());

    if let Err(e) = off_runtime(|| engine.parse_closure(script, file)) {
        log_error(&nu_utils::strip_ansi_string_likely(e.to_string()));
        return None;
    }

    Some(engine)
}
