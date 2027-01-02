//! `repoquiver` is a Model Context Protocol server and standalone codebase
//! intelligence CLI. It speaks MCP over stdin/stdout (logging to stderr), and
//! exposes direct CLI commands (`search`, `context`, `symbols`, `refs`,
//! `impact`, `review`, `map`, `call`) plus harness lifecycle subcommands
//! (`init`, `uninstall`, `sync`, `doctor`).

mod cli;
mod flags;

use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use repoquiver::config::{parse_refresh_interval, parse_toolset, Config, BUDGET_KEYS};
use repoquiver::harness;
use repoquiver::lsp;
use repoquiver::mcp::{self, Args, Runtime};
use repoquiver::watcher::FileWatcher;
use repoquiver::{log_info, log_warn};
use serde_json::{json, Value};
use signal_hook::consts::{SIGINT, SIGTERM};

use flags::{flag, text, FlagSet, Parsed, Spec, Stop};

/// The system allocators, musl's above all, serialize the parser threads.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The parsers are C and allocate on their own. Sends them to the same
/// allocator, which has to happen before the first parse.
fn use_allocator_for_parsers() {
    use libmimalloc_sys::{mi_free, mi_malloc, mi_realloc, mi_zalloc};

    unsafe extern "C" fn zeroed(count: usize, size: usize) -> *mut std::ffi::c_void {
        match count.checked_mul(size) {
            // SAFETY: allocating has no requirements.
            Some(bytes) => unsafe { mi_zalloc(bytes) },
            None => std::ptr::null_mut(),
        }
    }
    unsafe extern "C" fn allocate(size: usize) -> *mut std::ffi::c_void {
        // SAFETY: as above.
        unsafe { mi_malloc(size) }
    }
    unsafe extern "C" fn resize(
        pointer: *mut std::ffi::c_void,
        size: usize,
    ) -> *mut std::ffi::c_void {
        // SAFETY: the parser passes back only what these functions returned.
        unsafe { mi_realloc(pointer, size) }
    }
    unsafe extern "C" fn release(pointer: *mut std::ffi::c_void) {
        // SAFETY: as above.
        unsafe { mi_free(pointer) }
    }
    // SAFETY: called once at the start of `main`, so nothing the parsers free
    // was allocated elsewhere.
    unsafe {
        tree_sitter::set_allocator(Some(allocate), Some(zeroed), Some(resize), Some(release));
    }
}

const VERSION: &str = mcp::VERSION;

/// How long shutting down may take after a stop signal before the process is
/// ended anyway.
const STOP_DEADLINE: Duration = Duration::from_secs(5);

/// Set once a stop signal has arrived.
static STOPPING: AtomicBool = AtomicBool::new(false);

fn out(message: impl std::fmt::Display) {
    // Not println!, which panics when the reader has gone away.
    let _ = writeln!(io::stdout(), "{message}");
}

fn err(message: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "{message}");
}

fn main() {
    use_allocator_for_parsers();
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    std::process::exit(run(&args));
}

fn run(args: &[String]) -> i32 {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("init") => init(rest),
        Some("uninstall") => uninstall(rest),
        Some("sync") => sync(rest),
        Some("doctor") => doctor(rest),
        Some("serve") => serve(rest),
        Some("call") => cli::call(rest),
        Some("search") => cli::search(rest),
        Some("context") => cli::context(rest),
        Some("symbols") => cli::symbols(rest),
        Some("refs") => cli::refs(rest),
        Some("impact") => cli::impact(rest),
        Some("review") => cli::review(rest),
        Some("map") => cli::map(rest),
        Some("help") => serve(&["--help".to_string()]),
        _ => serve(args),
    }
}

/// Parses a subcommand's flags, or says what to exit with.
fn parse(command: &'static str, specs: &'static [Spec], args: &[String]) -> Result<Parsed, i32> {
    let set = FlagSet { specs };
    let parsed = set.parse(args).map_err(|stop| {
        let usage = format!("Usage of repoquiver {command}:\n{}", set.defaults());
        match stop {
            Stop::Help => {
                let _ = write!(io::stderr(), "{usage}");
                0
            }
            Stop::Invalid { message, .. } => {
                let _ = write!(io::stderr(), "{message}\n{usage}");
                2
            }
        }
    })?;
    no_arguments(&parsed)?;
    Ok(parsed)
}

/// Refuses what is not a flag. Ignoring it would ignore every flag after it
/// too, such as the `--dry-run` of `init some/dir --dry-run`.
fn no_arguments(flags: &Parsed) -> Result<(), i32> {
    let Some(first) = flags.rest().first() else {
        return Ok(());
    };
    err(format_args!(
        "unexpected argument {}: nothing was done. Name the directory with --project; \
         a boolean flag takes its value with =, as in --watch=false",
        repoquiver::util::quote(first)
    ));
    Err(2)
}

const SERVE_FLAGS: &[Spec] = &[
    text("config", "", "YAML config file (overrides CONFIG_PATH)"),
    flag("list-tools", false, "print the tool names and exit"),
    flag(
        "lsp",
        false,
        "type-aware references through installed language servers; trusted projects only",
    ),
    flag(
        "lsp-restricted",
        false,
        "with --lsp, start them without network, credential files or other variables (Linux, macOS)",
    ),
    text(
        "index-timeout",
        "",
        "budget: time one scan may spend reading files, e.g. 30s (default: no limit)",
    ),
    text(
        "max-file-size",
        "",
        "budget: leave out larger files, e.g. 2MB (default: no limit)",
    ),
    text(
        "max-files",
        "",
        "budget: index at most this many files (default: no limit)",
    ),
    text(
        "max-memory",
        "",
        "budget: add no files while the process holds more, e.g. 2GB (default: no limit)",
    ),
    text(
        "max-total-size",
        "",
        "budget: index source files adding up to at most this, e.g. 500MB (default: no limit)",
    ),
    text(
        "parse-timeout",
        "",
        "parser time per file, after which it is only partly parsed (default 2s)",
    ),
    text(
        "project",
        "",
        "project directory to index (overrides PROJECT_PATH)",
    ),
    text(
        "refresh-interval",
        "",
        "max index staleness before a query rescans, e.g. 2s, 0, off (rely on --watch)",
    ),
    text(
        "tools",
        "",
        "tools to offer: core (10, less agent context) or all (default)",
    ),
    flag(
        "verbose",
        false,
        "debug logging to stderr (same as VERBOSE=true)",
    ),
    flag("version", false, "print the version and exit"),
    flag(
        "watch",
        true,
        "watch files for changes automatically (default true, pass --watch=false to disable)",
    ),
];

fn serve_usage(set: &FlagSet) -> String {
    format!("RepoQuiver {VERSION} - Codebase intelligence MCP server & CLI\n\n\
         Usage:\n  \
         repoquiver [flags]                   Start MCP stdio server\n  \
         repoquiver search [flags] <query>    Ranked codebase search (--semantic for topic search)\n  \
         repoquiver context [flags] [task]    Pack the most relevant code for a task into a token budget\n  \
         repoquiver symbols [flags] <query>   Find symbol definitions with signatures and ranges\n  \
         repoquiver refs [flags] <symbol>     Find references and callers of a symbol\n  \
         repoquiver impact [flags] <file> [s] Trace callers, callees, blast radius, and affected tests\n  \
         repoquiver review [flags]            Review uncommitted changes or a commit range\n  \
         repoquiver map [flags]               Print the repository skeleton map\n  \
         repoquiver call <tool> [k=v ...]     Invoke any MCP tool directly (--args JSON or key=value)\n  \
         repoquiver init [flags]              Auto-detect and configure AI harnesses (--dry-run supported)\n  \
         repoquiver uninstall [flags]         Safely remove RepoQuiver harness config entries\n  \
         repoquiver sync [flags]              Run offline post-edit index & heuristic sync\n  \
         repoquiver doctor [flags]            Verify runtime, storage persistence, index, and harness setup\n\n\
         Flags:\n{}\n\
         Environment: PROJECT_PATH, CONFIG_PATH, WATCH, VERBOSE, WORKERS, REFRESH_INTERVAL, HISTORY_DIR, REPOQUIVER_LSP, REPOQUIVER_LSP_RESTRICTED, REPOQUIVER_TOOLS,\n  \
         and for budgets REPOQUIVER_ followed by MAX_FILE_SIZE, MAX_FILES, MAX_TOTAL_SIZE, MAX_MEMORY,\n  \
         INDEX_TIMEOUT or PARSE_TIMEOUT\n", set.defaults())
}

/// An I/O failure reading the config file, worded as before.
fn read_failure(path: &Path, error: &anyhow::Error) -> String {
    match error.downcast_ref::<io::Error>() {
        Some(cause) => {
            let operation = if path.is_dir() { "read" } else { "open" };
            let text = cause.to_string();
            let reason = text.split(" (os error ").next().unwrap_or_default();
            format!(
                "failed to read config file: {operation} {}: {}",
                path.display(),
                reason.to_lowercase()
            )
        }
        None => format!("{error:#}"),
    }
}

/// Defaults, then the config file, then the environment.
fn load_config(flag_path: &str) -> Result<Config> {
    let path = match flag_path {
        "" => std::env::var_os("CONFIG_PATH").map(PathBuf::from),
        given => Some(PathBuf::from(given)),
    };
    let mut config = match path.filter(|p| !p.as_os_str().is_empty()) {
        Some(path) => Config::load(&path)
            .map_err(|e| anyhow!("failed to load config: {}", read_failure(&path, &e)))?,
        None => Config::default(),
    };
    config
        .apply_env()
        .map_err(|e| anyhow!("invalid environment configuration: {e:#}"))?;
    Ok(config)
}

/// The configuration for `serve`: flags that were given override the rest.
fn serve_config(flags: &Parsed) -> Result<Config> {
    let mut config = load_config(flags.text("config"))?;
    if flags.given("project") {
        config.project_path = PathBuf::from(flags.text("project"));
    }
    if flags.given("watch") {
        config.watch = flags.flag("watch");
    }
    if flags.given("verbose") {
        config.verbose = flags.flag("verbose");
    }
    if flags.given("lsp") {
        config.lsp = flags.flag("lsp");
    }
    if flags.given("lsp-restricted") {
        config.lsp_restricted = flags.flag("lsp-restricted");
    }
    let invalid = |e: anyhow::Error| anyhow!("invalid configuration: {e:#}");
    if flags.given("tools") {
        config.core_tools = parse_toolset(flags.text("tools")).map_err(invalid)?;
    }
    if !flags.text("refresh-interval").trim().is_empty() {
        config.refresh_interval =
            parse_refresh_interval(flags.text("refresh-interval")).map_err(invalid)?;
    }
    for (key, _) in BUDGET_KEYS {
        let flag = key.replace('_', "-");
        if !flags.text(&flag).trim().is_empty() {
            config.set_budget(key, flags.text(&flag)).map_err(invalid)?;
        }
    }
    config.normalize().map_err(invalid)?;
    Ok(config)
}

/// Ends the process without waiting for anything. Language servers are killed
/// first, as they would outlive it. Nothing is logged: a client that is not
/// reading could hold the exit up.
fn force_exit(signal: i32) -> ! {
    lsp::kill_servers();
    std::process::exit(128 + signal)
}

/// Asks for an orderly shutdown, and limits how long it may take.
fn request_stop(signal: i32, stop: &Sender<()>) {
    STOPPING.store(true, Ordering::SeqCst);
    let _ = stop.send(());
    // Should the thread not start, a second signal still ends the process.
    let _ = thread::Builder::new()
        .name("deadline".to_string())
        .spawn(move || {
            thread::sleep(STOP_DEADLINE);
            force_exit(signal);
        });
}

/// Delivers when the process is asked to stop. A second signal, or a shutdown
/// that takes too long, ends it.
#[cfg(unix)]
fn stop_signals() -> io::Result<Receiver<()>> {
    let (sender, stop) = unbounded();
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM])?;
    thread::Builder::new()
        .name("signals".to_string())
        .spawn(move || {
            for (number, signal) in signals.forever().enumerate() {
                if number > 0 {
                    force_exit(signal);
                }
                request_stop(signal, &sender);
            }
        })?;
    Ok(stop)
}

/// Windows has no signal iterator, so counters are polled instead.
#[cfg(not(unix))]
fn stop_signals() -> io::Result<Receiver<()>> {
    use std::sync::atomic::{AtomicI32, AtomicUsize};
    let (sender, stop) = unbounded();
    let received = std::sync::Arc::new(AtomicUsize::new(0));
    let last = std::sync::Arc::new(AtomicI32::new(0));
    for signal in [SIGINT, SIGTERM] {
        let (received, last) = (received.clone(), last.clone());
        // SAFETY: the handler only writes atomics.
        unsafe {
            signal_hook::low_level::register(signal, move || {
                last.store(signal, Ordering::SeqCst);
                received.fetch_add(1, Ordering::SeqCst);
            })?;
        }
    }
    thread::Builder::new()
        .name("signals".to_string())
        .spawn(move || {
            let wait_for = |count| {
                while received.load(Ordering::SeqCst) < count {
                    thread::sleep(Duration::from_millis(100));
                }
            };
            wait_for(1);
            request_stop(last.load(Ordering::SeqCst), &sender);
            wait_for(2);
            force_exit(last.load(Ordering::SeqCst));
        })?;
    Ok(stop)
}

fn serve(args: &[String]) -> i32 {
    let set = FlagSet { specs: SERVE_FLAGS };
    let flags = match set.parse(args) {
        Ok(flags) => flags,
        Err(Stop::Help) => {
            let _ = write!(io::stderr(), "{}", serve_usage(&set));
            return 0;
        }
        Err(Stop::Invalid { undefined, .. }) if undefined.as_deref() == Some("transport") => {
            err("the -transport flag is not supported: the http transport was removed in \
                 RepoQuiver 2.0.0 together with the web console, and repoquiver serves MCP over stdio");
            return 2;
        }
        Err(Stop::Invalid { message, .. }) => {
            let _ = write!(io::stderr(), "{message}\n{}", serve_usage(&set));
            return 2;
        }
    };
    if let Err(code) = no_arguments(&flags) {
        return code;
    }
    if flags.flag("version") {
        out(format_args!("repoquiver {VERSION}"));
        return 0;
    }
    if flags.flag("list-tools") {
        let chosen = match flags.given("tools") {
            true => flags.text("tools").to_string(),
            false => std::env::var("REPOQUIVER_TOOLS").unwrap_or_default(),
        };
        let core = match parse_toolset(&chosen) {
            Ok(core) => core,
            Err(e) => {
                err(format_args!("{e:#}"));
                return 1;
            }
        };
        let mut names = mcp::tool_names().to_vec();
        if core {
            names.retain(|name| mcp::CORE_TOOLS.contains(name));
        }
        out(names.join("\n"));
        return 0;
    }
    match serve_config(&flags).and_then(|config| run_server(&config)) {
        Ok(()) => 0,
        Err(e) => {
            err(format_args!("{e:#}"));
            1
        }
    }
}

/// Serves MCP over stdio until the input ends or a signal arrives.
fn run_server(config: &Config) -> Result<()> {
    let runtime =
        std::sync::Arc::new(Runtime::new(config).map_err(|e| anyhow!("failed to start: {e:#}"))?);
    let stop = stop_signals().map_err(|e| anyhow!("failed to start: {e}"))?;
    // Left by runs that were killed; not worth delaying the start for.
    let _ = thread::Builder::new()
        .name("cleanup".to_string())
        .spawn(lsp::remove_stale_directories);

    let watcher = runtime
        .config()
        .watch
        .then(|| {
            let watcher = FileWatcher::new(runtime.indexer())?;
            watcher.start(&runtime.config().project_path)?;
            Ok::<_, anyhow::Error>(watcher)
        })
        .transpose()
        // Queries still rescan on demand, so watching is an optimization.
        .unwrap_or_else(|e| {
            log_warn!("file watching disabled: {e:#}");
            runtime.note_watch_failed();
            None
        });
    let warm_up = runtime.warm_up();

    log_info!(
        "RepoQuiver {VERSION} serving MCP over stdio for {}",
        config.project_path.display()
    );
    let served = mcp::serve(&runtime, BufReader::new(io::stdin()), io::stdout(), &stop);
    log_info!("shutting down");

    if STOPPING.load(Ordering::SeqCst) {
        // Saved first, as stopping language servers politely can take a while.
        // The first scan is not waited for, except that it may hold the index:
        // then the deadline ends the process, leaving the index as last saved.
        if let Err(e) = runtime.indexer().close() {
            log_warn!("failed to close the index cleanly: {e:#}");
        }
    }
    if let Some(watcher) = watcher {
        let _ = watcher.close();
    }
    if let Some(warm_up) = warm_up.filter(|_| !STOPPING.load(Ordering::SeqCst)) {
        let _ = warm_up.join();
    }
    close(&runtime);
    served.map_err(|e| anyhow!("server stopped: {e}"))
}

const INIT_FLAGS: &[Spec] = &[
    flag("dry-run", false, "preview files without writing to disk"),
    text("harness", "auto", "auto, all, claude, cursor, windsurf, vscode, or universal"),
    flag("json", false, "output JSON"),
    flag("lsp", false, "enable type-aware references (language servers can run project code; trusted projects only)"),
    text("project", ".", "target repository directory"),
    text("server-url", "http://localhost:3000", "ignored; the http transport was removed"),
    text(
        "tools",
        "all",
        "tools the configured server offers: core (10) or all",
    ),
    text(
        "transport",
        "stdio-go",
        "stdio-go (http was removed in 2.0.0)",
    ),
];

fn init(args: &[String]) -> i32 {
    let flags = match parse("init", INIT_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    if flags.given("server-url") {
        err("warning: --server-url is ignored; the http transport was removed");
    }
    let binary = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repoquiver".to_string());
    let core_tools = match parse_toolset(flags.text("tools")) {
        Ok(core) => core,
        Err(e) => {
            err(format_args!("init failed: {e:#}"));
            return 1;
        }
    };
    let result = harness::install(&harness::Options {
        project_root: PathBuf::from(flags.text("project")),
        harness: flags.text("harness").to_string(),
        transport: flags.text("transport").to_string(),
        binary_path: binary,
        dry_run: flags.flag("dry-run"),
        lsp: flags.flag("lsp"),
        core_tools,
        ..harness::Options::default()
    });
    let result = match result {
        Ok(result) => result,
        Err(e) => {
            err(format_args!("init failed: {e:#}"));
            return 1;
        }
    };
    if flags.flag("json") {
        out(result.to_json());
        return 0;
    }
    let action = if result.dry_run {
        "dry-run preview"
    } else {
        "initialized"
    };
    out(format_args!(
        "RepoQuiver {VERSION} {action} for {}",
        result.project_root
    ));
    out(format_args!("  Transport: {}", result.transport));
    out(format_args!(
        "  Harnesses: {}",
        result.selected_harnesses.join(", ")
    ));
    out(format_args!(
        "  Files ({}): {}",
        result.written_files.len(),
        result.written_files.join(", ")
    ));
    if !result.skipped_files.is_empty() {
        out(format_args!(
            "  Left unchanged (edited or hand-written): {}",
            result.skipped_files.join(", ")
        ));
    }
    for warning in &result.warnings {
        out(format_args!("  Warning: {warning}"));
    }
    0
}

const UNINSTALL_FLAGS: &[Spec] = &[
    flag("dry-run", false, "preview removals without modifying files"),
    text(
        "harness",
        "all",
        "all, auto (the same as all), claude, cursor, windsurf, vscode, or universal",
    ),
    flag("json", false, "output JSON"),
    text("project", ".", "target repository directory"),
];

fn uninstall(args: &[String]) -> i32 {
    let flags = match parse("uninstall", UNINSTALL_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let result = harness::uninstall(&harness::Options {
        project_root: PathBuf::from(flags.text("project")),
        harness: flags.text("harness").to_string(),
        dry_run: flags.flag("dry-run"),
        ..harness::Options::default()
    });
    let result = match result {
        Ok(result) => result,
        Err(e) => {
            err(format_args!("uninstall failed: {e:#}"));
            return 1;
        }
    };
    if flags.flag("json") {
        out(result.to_json());
        return 0;
    }
    let action = if result.dry_run {
        "uninstall dry-run"
    } else {
        "uninstalled"
    };
    out(format_args!(
        "RepoQuiver {VERSION} {action} for {}",
        result.project_root
    ));
    out(format_args!(
        "  Cleaned files ({}): {}",
        result.cleaned_files.len(),
        join_or_none(&result.cleaned_files)
    ));
    out(format_args!(
        "  Removed files ({}): {}",
        result.removed_files.len(),
        join_or_none(&result.removed_files)
    ));
    0
}

const SYNC_FLAGS: &[Spec] = &[
    text("files", "", "comma-separated modified file paths"),
    flag(
        "hook",
        false,
        "run as an agent's PostToolUse hook: read its JSON on stdin and reply with what the agent should know",
    ),
    text("project", ".", "target repository directory"),
    text(
        "summary",
        "PostToolUse auto-sync",
        "summary for persistent project memory",
    ),
];

/// A runtime for a one-off command, which reads only HISTORY_DIR from the
/// environment and does not watch. Also returns the project path as given, made
/// absolute but with links unresolved. `open` is how the command shares the
/// index with a running server.
fn command_runtime(
    command: &str,
    project: &str,
    open: fn(&Config) -> Result<Runtime>,
) -> Result<(Runtime, PathBuf), i32> {
    let mut config = Config {
        project_path: PathBuf::from(project),
        watch: false,
        ..Config::default()
    };
    if let Some(history) = std::env::var("HISTORY_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        config.history_dir = Some(PathBuf::from(history));
    }
    config.normalize().map_err(|e| {
        err(format_args!("invalid project: {e:#}"));
        1
    })?;
    let runtime = open(&config).map_err(|e| {
        err(format_args!("{command} failed: {e:#}"));
        1
    })?;
    Ok((runtime, config.project_path))
}

fn close(runtime: &Runtime) {
    if let Err(e) = runtime.close() {
        log_warn!("failed to close the index cleanly: {e:#}");
    }
}

fn sync(args: &[String]) -> i32 {
    let flags = match parse("sync", SYNC_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    // The hook runs after every edit, mostly while a server holds the index.
    let project = flags.text("project");
    let runtime = match command_runtime("sync init", project, Runtime::new_beside_server) {
        Ok((runtime, _)) => runtime,
        Err(code) => return code,
    };
    let hook = flags.flag("hook");
    let edited = hook.then(|| edited_file(io::stdin().lock())).flatten();
    let mut arguments = Args::new();
    for name in ["files", "summary"] {
        arguments.insert(name.to_string(), flags.text(name).into());
    }
    if let Some(file) = &edited {
        arguments.insert("files".to_string(), json!([file]));
    }
    arguments.insert("record_memory".to_string(), true.into());
    // In hook mode for a known edited file, `edit_notes` runs targeted checks
    // and affected-test analysis while `sync_after_edit`'s prose is discarded.
    arguments.insert(
        "run_checks".to_string(),
        (!(hook && edited.is_some())).into(),
    );
    let result = runtime.call_tool("sync_after_edit", &arguments);
    let note = match &edited {
        Some(file) if !result.is_error => runtime.edit_notes(file),
        _ => String::new(),
    };
    close(&runtime);
    if result.is_error {
        err(format_args!("sync failed: {}", result.text.trim()));
        return 1;
    }
    if !hook {
        out(result.text);
    } else if !note.is_empty() {
        out(hook_reply(&note));
    }
    0
}

/// The most read of what a hook is given, which holds the text written.
const MAX_HOOK_INPUT: u64 = 16 << 20;

/// The file a PostToolUse hook says was edited.
fn edited_file(input: impl io::Read) -> Option<String> {
    use io::Read;
    let mut data = Vec::new();
    input.take(MAX_HOOK_INPUT).read_to_end(&mut data).ok()?;
    let event: Value = serde_json::from_slice(&data).ok()?;
    let input = event.get("tool_input")?;
    // Agents name it differently.
    let path = [
        "file_path",
        "filePath",
        "path",
        "targetFile",
        "notebook_path",
    ]
    .iter()
    .find_map(|key| input.get(key)?.as_str())?;
    (!path.is_empty()).then(|| path.to_string())
}

/// The reply that puts `note` in front of the agent.
fn hook_reply(note: &str) -> String {
    json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": note}})
        .to_string()
}

const DOCTOR_FLAGS: &[Spec] = &[
    flag("json", false, "output JSON"),
    text("project", ".", "target repository directory"),
];

fn join_or_none<S: AsRef<str>>(items: &[S]) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    let items: Vec<&str> = items.iter().map(AsRef::as_ref).collect();
    items.join(", ")
}

/// An empty list is reported as null.
fn list_or_null<S: serde::Serialize>(items: &[S]) -> Value {
    if items.is_empty() {
        Value::Null
    } else {
        json!(items)
    }
}

/// The platform this was built for, named as `os/arch`.
fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    };
    format!("{os}/{arch}")
}

/// Returns Linux's `fs.inotify.max_user_watches` when it is low enough to risk
/// breaking file watching on medium-to-large repositories.
#[cfg(target_os = "linux")]
fn low_inotify_watch_limit() -> Option<usize> {
    let text = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches").ok()?;
    let limit: usize = text.trim().parse().ok()?;
    (limit < 65_536).then_some(limit)
}

#[cfg(not(target_os = "linux"))]
fn low_inotify_watch_limit() -> Option<usize> {
    None
}

fn doctor(args: &[String]) -> i32 {
    let flags = match parse("doctor", DOCTOR_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let project = flags.text("project");
    let (runtime, project) = match command_runtime("doctor", project, Runtime::new_beside_server) {
        Ok(started) => started,
        Err(code) => return code,
    };
    let index = runtime.indexer();
    if let Err(e) = index.index("") {
        err(format_args!("index check failed: {e:#}"));
        close(&runtime);
        return 1;
    }
    let status = index.status();
    let stats = index.stats();
    let files = stats.files;
    let symbols = stats.total_symbols;
    let estimated_tokens = stats.total_tokens;
    let cycles = index.find_import_cycles(10).len();
    let git = Command::new("git")
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(
            || "unavailable".to_string(),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
        );
    let git_status = runtime.git_status();
    let git_branch = git_status.as_ref().map(|s| s.branch.clone());
    let git_dirty = git_status
        .as_ref()
        .map(|s| s.modified.len() + s.added.len() + s.deleted.len() + s.untracked.len());
    let detected = harness::detect(&project, None);
    let installed = harness::installed(&project);
    let storage = if status.persistent {
        "persistent (disk)".to_string()
    } else {
        format!("degraded memory-only ({})", status.persist_reason)
    };
    let unsaved_sessions = runtime.unsaved_sessions().map(str::to_string);
    // A server holding the index is normal; nothing else may keep it unsaved.
    let healthy = unsaved_sessions.is_none() && (status.persistent || index.held_elsewhere());
    let configured = load_config("").unwrap_or_default();
    let enabled = configured.lsp;
    let servers = lsp::Manager::new(&project);
    if configured.lsp_restricted {
        servers.restrict();
    }
    let (ready, missing) = servers.available();
    let mut warnings = Vec::new();
    if let Some(limit) = low_inotify_watch_limit() {
        warnings.push(format!(
            "Linux inotify max_user_watches is {limit} (< 65536); watching large repositories may fail (raise fs.inotify.max_user_watches via sysctl)"
        ));
    }
    if !status.persistent && !index.held_elsewhere() {
        warnings.push(format!(
            "index storage is memory-only ({}); check write permissions on .repoquiver/ or set HISTORY_DIR",
            status.persist_reason
        ));
    }
    if let Some(reason) = &unsaved_sessions {
        warnings.push(format!(
            "sessions are memory-only ({reason}); check write permissions on .repoquiver/sessions"
        ));
    }
    if enabled && ready.is_empty() {
        warnings.push(
            "LSP is enabled but no supported language servers were found on PATH".to_string(),
        );
    }
    let (tools, resources, prompts) = (
        mcp::tool_names().len(),
        mcp::RESOURCE_URIS.len(),
        mcp::PROMPT_NAMES.len(),
    );
    let platform = platform();
    let project = project.display().to_string();
    close(&runtime);

    if flags.flag("json") {
        // Keys are written sorted.
        let report = json!({
            "ok": healthy,
            "languageServers": {
                "enabled": enabled,
                "restricted": configured.lsp_restricted,
                "ready": list_or_null(&ready),
                "unavailable": list_or_null(&missing),
            },
            "version": VERSION,
            "runtime": platform,
            "projectRoot": project,
            "git": git,
            "gitBranch": git_branch,
            "gitDirtyFiles": git_dirty,
            "indexedFiles": files,
            "indexedSymbols": symbols,
            "estimatedTokens": estimated_tokens,
            "storagePersistent": status.persistent,
            "storageMode": storage,
            "sessionsPersistent": unsaved_sessions.is_none(),
            "importCycles": cycles,
            "toolCount": tools,
            "resourceCount": resources,
            "promptCount": prompts,
            "detectedHarnesses": list_or_null(&detected),
            "installedHarnesses": list_or_null(&installed),
            "warnings": list_or_null(&warnings),
        });
        match serde_json::to_string_pretty(&report) {
            Ok(text) => out(escape_html(&text)),
            Err(e) => {
                err(format_args!("doctor failed: {e}"));
                return 1;
            }
        }
        return 0;
    }
    out(format_args!("RepoQuiver Doctor ({VERSION})"));
    out(format_args!("  Runtime:            {platform}"));
    out(format_args!("  Project:            {project}"));
    out(format_args!("  Storage:            {storage}"));
    if let Some(reason) = &unsaved_sessions {
        out(format_args!(
            "  Sessions:           NOT saved, kept in memory only ({reason})"
        ));
    }
    out(format_args!("  Git:                {git}"));
    if let (Some(branch), Some(dirty)) = (&git_branch, git_dirty) {
        out(format_args!(
            "  Git workspace:      branch {branch} ({dirty} uncommitted)"
        ));
    }
    out(format_args!(
        "  Indexed files:      {files} ({symbols} symbols, ~{estimated_tokens} tokens, import cycles: {cycles})"
    ));
    out(format_args!(
        "  MCP surface:        {tools} tools, {resources} resources, {prompts} prompts"
    ));
    out(format_args!(
        "  Detected harnesses: {}",
        join_or_none(&detected)
    ));
    out(format_args!(
        "  Installed configs:  {}",
        join_or_none(&installed)
    ));
    let state = if enabled && configured.lsp_restricted {
        "on, restricted"
    } else if enabled {
        "on"
    } else {
        "off (enable with --lsp or REPOQUIVER_LSP=1)"
    };
    out(format_args!(
        "  Type-aware refs:    {state}; servers found: {}",
        join_or_none(&ready)
    ));
    let refused = missing
        .iter()
        .filter(|why| why.contains("restricted mode:"));
    // Where no server can run it is one reason, said once.
    for why in refused.take(if ready.is_empty() { 1 } else { usize::MAX }) {
        out(format_args!("  Warning: {why}"));
    }
    for warning in &warnings {
        out(format_args!("  Warning: {warning}"));
    }
    0
}

/// Escapes the characters earlier releases escaped in JSON. They only occur
/// inside strings.
fn escape_html(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edited_file_is_read_from_a_hooks_input() {
        for (input, want) in [
            (r#"{"tool_input":{"file_path":"/p/a.rs"}}"#, Some("/p/a.rs")),
            (
                r#"{"tool_input":{"path":"/p/b.rs","newStr":"x"}}"#,
                Some("/p/b.rs"),
            ),
            (r#"{"tool_input":{"targetFile":"c.rs"}}"#, Some("c.rs")),
            (r#"{"tool_input":{"command":"ls"}}"#, None),
            ("not json", None),
        ] {
            assert_eq!(edited_file(input.as_bytes()).as_deref(), want, "{input}");
        }
    }

    fn run_words(words: &[&str]) -> i32 {
        let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        run(&args)
    }

    #[test]
    fn informational_flags_exit_cleanly() {
        for args in [["--version"], ["--list-tools"], ["--help"]] {
            assert_eq!(run_words(&args), 0, "{args:?}");
        }
        assert_eq!(run_words(&["--no-such-flag"]), 2);
        assert_eq!(run_words(&["--transport", "http"]), 2);
        assert_eq!(run_words(&["serve", "-transport=http"]), 2);
    }

    #[test]
    fn what_is_not_a_flag_stops_the_command() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().to_str().unwrap();
        // Ignoring "somewhere" would ignore --dry-run too, and write files.
        for words in [
            &["init", "--project", path, "somewhere", "--dry-run"][..],
            &["uninstall", "somewhere"],
            &["sync", "main.go"],
            &["doctor", "--project", path, "extra"],
            &["--watch", "false"],
            &["no-such-command"],
        ] {
            assert_eq!(run_words(words), 2, "{words:?}");
        }
        assert_eq!(std::fs::read_dir(project.path()).unwrap().count(), 0);
        assert_eq!(run_words(&["help"]), 0);
        assert_eq!(run_words(&["--tools", "core", "--list-tools"]), 0);
        assert_eq!(run_words(&["--tools", "some", "--list-tools"]), 1);
    }

    #[test]
    fn an_invalid_project_fails_fast() {
        assert_eq!(run_words(&["--project", "/definitely/not/a/real/path"]), 1);
    }

    // The one test that changes the environment of this binary.
    #[test]
    fn init_sync_doctor_and_uninstall() {
        let history = tempfile::tempdir().unwrap();
        std::env::set_var("HISTORY_DIR", history.path());
        let root = tempfile::tempdir().unwrap();
        let project = root.path().to_str().unwrap();
        let at = ["--project", project];
        let command = |name: &str, rest: &[&str]| {
            let words: Vec<&str> = [name].iter().chain(&at).chain(rest).copied().collect();
            run_words(&words)
        };
        let init = ["--harness", "universal", "--json"];
        assert_eq!(command("init", &[&init[..], &["--dry-run"]].concat()), 0);
        assert!(!root.path().join("AGENTS.md").exists());
        assert_eq!(command("init", &init), 0);
        assert!(root.path().join("AGENTS.md").exists());
        assert_eq!(command("init", &["--transport", "http"]), 1);
        assert_eq!(command("doctor", &["--json"]), 0);
        assert_eq!(command("doctor", &[]), 0);
        std::fs::write(
            root.path().join("store.rs"),
            "pub struct Store;\nimpl Store {\n    pub fn save(&self) -> usize { 1 }\n}\npub fn run() { Store.save(); }\n",
        )
        .unwrap();
        assert_eq!(command("search", &["save", "--limit", "5"]), 0);
        assert_eq!(command("search", &["--semantic", "storage"]), 0);
        assert_eq!(command("context", &["save", "--tokens", "1000"]), 0);
        assert_eq!(command("symbols", &["Store::save", "--exported"]), 0);
        assert_eq!(command("refs", &["save", "--kind", "call"]), 0);
        assert_eq!(
            command("impact", &["store.rs", "run", "--direction", "callees"]),
            0
        );
        assert_eq!(command("map", &["--tokens", "1000"]), 0);
        assert_eq!(
            command("call", &["find_symbol", "query=save", "limit=5", "--json"]),
            0
        );
        assert_eq!(command("sync", &["--summary", "cli test"]), 0);
        assert_eq!(command("uninstall", &["--json"]), 0);
        assert!(!root.path().join("AGENTS.md").exists());
        std::env::remove_var("HISTORY_DIR");
    }
}
