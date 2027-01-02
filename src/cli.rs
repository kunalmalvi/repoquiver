//! Standalone CLI subcommands (`call`, `search`, `context`, `symbols`, `refs`,
//! `impact`, `review`, `map`) that run directly against the local index beside
//! any running MCP server.

use std::io::{self, Read, Write};
use std::path::PathBuf;

use repoquiver::config::{parse_bool, Config};
use repoquiver::mcp::{self, Args, Runtime};
use repoquiver::{log_warn, util};
use serde_json::{json, Value};

use crate::flags::{flag, text, FlagSet, Parsed, Spec, Stop};

/// Cap on JSON read from stdin by `call --args -`.
const MAX_ARGS_STDIN: u64 = 16 << 20;

struct QueryOpts<'a> {
    project: &'a str,
    json: bool,
    verbose: bool,
    lsp: bool,
    lsp_restricted: bool,
    history_dir: Option<PathBuf>,
}

impl<'a> QueryOpts<'a> {
    fn from_flags(flags: &'a Parsed, with_lsp: bool) -> Self {
        QueryOpts {
            project: flags.text("project"),
            json: flags.flag("json"),
            verbose: flags.flag("verbose"),
            lsp: with_lsp && flags.flag("lsp"),
            lsp_restricted: with_lsp && flags.flag("lsp-restricted"),
            history_dir: None,
        }
    }
}

fn parse_query(
    command: &str,
    synopsis: &str,
    specs: &'static [Spec],
    args: &[String],
) -> Result<Parsed, i32> {
    let set = FlagSet { specs };
    set.parse_interspersed(args).map_err(|stop| {
        let usage = format!(
            "Usage: repoquiver {command} {synopsis}\n\nFlags:\n{}",
            set.defaults()
        );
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
    })
}

fn parse_positive_int(flag_name: &str, raw: &str) -> Result<Option<i64>, i32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.parse::<i64>() {
        Ok(value) if value > 0 => Ok(Some(value)),
        _ => {
            let _ = writeln!(
                io::stderr(),
                "invalid value {} for --{flag_name}: expected a positive integer",
                util::quote(raw)
            );
            Err(2)
        }
    }
}

fn insert_non_empty(args: &mut Args, key: &str, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() {
        args.insert(key.to_string(), Value::String(trimmed.to_string()));
    }
}

/// Coerces a `key=value` CLI argument using the registered MCP tool schema so
/// numeric and boolean parameters arrive typed while string queries like
/// `query=123` remain strings.
pub(crate) fn coerce_tool_arg(tool: &str, key: &str, raw: &str) -> Result<Value, String> {
    match mcp::tool_param_kind(tool, key) {
        Some("number") => {
            if let Ok(n) = raw.trim().parse::<i64>() {
                Ok(Value::Number(n.into()))
            } else if let Ok(f) = raw.trim().parse::<f64>() {
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .ok_or_else(|| format!("invalid number for {key}: {}", util::quote(raw)))
            } else {
                Err(format!("invalid number for {key}: {}", util::quote(raw)))
            }
        }
        Some("boolean") => parse_bool(raw)
            .map(Value::Bool)
            .map_err(|_| format!("invalid boolean for {key}: {}", util::quote(raw))),
        Some("string") => {
            if mcp::tool_param_accepts_list(tool, key) && raw.trim_start().starts_with('[') {
                if let Ok(items) = serde_json::from_str::<Vec<String>>(raw) {
                    return Ok(Value::Array(items.into_iter().map(Value::String).collect()));
                }
            }
            Ok(Value::String(raw.to_string()))
        }
        _ => Ok(Value::String(raw.to_string())),
    }
}

fn run_tool(tool: &str, args: &Args, opts: &QueryOpts<'_>) -> i32 {
    run_tool_to(tool, args, opts, &mut io::stdout(), &mut io::stderr())
}

fn run_tool_to(
    tool: &str,
    args: &Args,
    opts: &QueryOpts<'_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> i32 {
    let mut config = Config {
        project_path: PathBuf::from(opts.project),
        watch: false,
        verbose: opts.verbose,
        quiet: !opts.verbose,
        lsp: opts.lsp,
        lsp_restricted: opts.lsp_restricted,
        ..Config::default()
    };
    if let Some(history) = &opts.history_dir {
        config.history_dir = Some(history.clone());
    } else if let Some(history) = std::env::var("HISTORY_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        config.history_dir = Some(PathBuf::from(history));
    }
    if let Err(e) = config.normalize() {
        let _ = writeln!(stderr, "invalid project: {e:#}");
        return 1;
    }
    let runtime = match Runtime::new_beside_server(&config) {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = writeln!(stderr, "{tool} failed: {e:#}");
            return 1;
        }
    };
    let result = runtime.call_tool(tool, args);
    if let Err(e) = runtime.close() {
        log_warn!("failed to close the index cleanly: {e:#}");
    }

    if opts.json {
        let payload = json!({
            "tool": tool,
            "ok": !result.is_error,
            "output": result.text,
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
            }
            Err(e) => {
                let _ = writeln!(stderr, "failed to encode JSON output: {e}");
                return 1;
            }
        }
        return if result.is_error { 1 } else { 0 };
    }

    if result.is_error {
        let _ = writeln!(stderr, "{}", result.text.trim_end());
        1
    } else {
        let _ = writeln!(stdout, "{}", result.text.trim_end());
        0
    }
}

const CALL_FLAGS: &[Spec] = &[
    text(
        "args",
        "",
        "JSON object of tool arguments, or '-' to read from stdin",
    ),
    flag("json", false, "wrap output as JSON"),
    flag(
        "lsp",
        false,
        "enable type-aware references through installed language servers; trusted projects only",
    ),
    flag(
        "lsp-restricted",
        false,
        "with --lsp, run language servers without network, credential files or extra variables",
    ),
    text("project", ".", "target repository directory"),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn call(args: &[String]) -> i32 {
    let flags = match parse_query(
        "call",
        "<tool> [flags] [key=value ...]\n\nRun any of the 36 MCP tools directly (list them with `repoquiver --list-tools`).",
        CALL_FLAGS,
        args,
    ) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let Some((tool, pairs)) = flags.rest().split_first() else {
        let _ = writeln!(
            io::stderr(),
            "missing tool name (run `repoquiver --list-tools` to see available tools)"
        );
        return 2;
    };

    let mut tool_args = Args::new();
    let raw_json = flags.text("args").trim();
    if !raw_json.is_empty() {
        let text = if raw_json == "-" {
            let mut buf = String::new();
            if let Err(e) = io::stdin().take(MAX_ARGS_STDIN).read_to_string(&mut buf) {
                let _ = writeln!(io::stderr(), "failed to read --args from stdin: {e}");
                return 2;
            }
            buf
        } else {
            raw_json.to_string()
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => {
                for (k, v) in map {
                    tool_args.insert(k, v);
                }
            }
            Ok(_) => {
                let _ = writeln!(io::stderr(), "--args must be a JSON object");
                return 2;
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "invalid JSON in --args: {e}");
                return 2;
            }
        }
    }

    for pair in pairs {
        let Some((key, value)) = pair.split_once('=') else {
            let _ = writeln!(
                io::stderr(),
                "expected key=value argument, got {}",
                util::quote(pair)
            );
            return 2;
        };
        let key = key.trim();
        if key.is_empty() {
            let _ = writeln!(
                io::stderr(),
                "empty parameter name in {}",
                util::quote(pair)
            );
            return 2;
        }
        match coerce_tool_arg(tool, key, value) {
            Ok(coerced) => {
                tool_args.insert(key.to_string(), coerced);
            }
            Err(msg) => {
                let _ = writeln!(io::stderr(), "{msg}");
                return 2;
            }
        }
    }

    run_tool(tool, &tool_args, &QueryOpts::from_flags(&flags, true))
}

const SEARCH_FLAGS: &[Spec] = &[
    text(
        "exclude",
        "",
        "comma-separated path substrings or globs to exclude",
    ),
    flag("json", false, "wrap output as JSON"),
    text("language", "", "filter by language, e.g. rs, go, ts, py"),
    text("limit", "", "maximum matching files to return (default 10)"),
    text("project", ".", "target repository directory"),
    flag("regex", false, "treat query as a regex"),
    text("scope", "", "restrict search to a directory or file"),
    flag(
        "semantic",
        false,
        "use topic-expanded semantic_search instead of search_codebase",
    ),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn search(args: &[String]) -> i32 {
    let flags = match parse_query("search", "[flags] <query...>", SEARCH_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let query = flags.rest().join(" ");
    if query.trim().is_empty() {
        let _ = writeln!(io::stderr(), "missing search query");
        return 2;
    }
    let limit = match parse_positive_int("limit", flags.text("limit")) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let semantic = flags.flag("semantic");
    let mut tool_args = Args::new();
    tool_args.insert("query".to_string(), Value::String(query));
    if let Some(limit) = limit {
        tool_args.insert("limit".to_string(), Value::Number(limit.into()));
    }

    let tool = if semantic {
        if flags.flag("regex")
            || !flags.text("language").trim().is_empty()
            || !flags.text("exclude").trim().is_empty()
        {
            let _ = writeln!(
                io::stderr(),
                "--semantic only supports --scope and --limit (cannot be combined with --regex, --language, or --exclude)"
            );
            return 2;
        }
        insert_non_empty(&mut tool_args, "file_path", flags.text("scope"));
        "semantic_search"
    } else {
        insert_non_empty(&mut tool_args, "scope", flags.text("scope"));
        insert_non_empty(&mut tool_args, "language", flags.text("language"));
        insert_non_empty(&mut tool_args, "exclude", flags.text("exclude"));
        if flags.flag("regex") {
            tool_args.insert("regex".to_string(), Value::Bool(true));
        }
        "search_codebase"
    };

    run_tool(tool, &tool_args, &QueryOpts::from_flags(&flags, false))
}

const CONTEXT_FLAGS: &[Spec] = &[
    flag(
        "exclude-tests",
        false,
        "omit test files from packed context",
    ),
    text("file", "", "focus file to center context around"),
    flag("json", false, "wrap output as JSON"),
    text(
        "max-files",
        "",
        "maximum files shown with code (default 12)",
    ),
    text("project", ".", "target repository directory"),
    text("scope", "", "restrict search to a directory"),
    text("tokens", "", "token budget (default 8000)"),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn context(args: &[String]) -> i32 {
    let flags = match parse_query("context", "[flags] [task...]", CONTEXT_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let task = flags.rest().join(" ");
    let file = flags.text("file").trim();
    if task.trim().is_empty() && file.is_empty() {
        let _ = writeln!(io::stderr(), "provide a task description or --file");
        return 2;
    }
    let max_tokens = match parse_positive_int("tokens", flags.text("tokens")) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let max_files = match parse_positive_int("max-files", flags.text("max-files")) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut tool_args = Args::new();
    insert_non_empty(&mut tool_args, "task", &task);
    insert_non_empty(&mut tool_args, "file_path", file);
    insert_non_empty(&mut tool_args, "scope", flags.text("scope"));
    if let Some(tokens) = max_tokens {
        tool_args.insert("max_tokens".to_string(), Value::Number(tokens.into()));
    }
    if let Some(files) = max_files {
        tool_args.insert("max_files".to_string(), Value::Number(files.into()));
    }
    if flags.flag("exclude-tests") {
        tool_args.insert("exclude_tests".to_string(), Value::Bool(true));
    }

    run_tool(
        "get_task_context",
        &tool_args,
        &QueryOpts::from_flags(&flags, false),
    )
}

const SYMBOLS_FLAGS: &[Spec] = &[
    flag("body", false, "include each matched symbol's source body"),
    flag("exported", false, "only exported/public symbols"),
    flag("json", false, "wrap output as JSON"),
    text(
        "kind",
        "",
        "function, method, type, struct, class, interface, enum, trait, or constant",
    ),
    text("language", "", "filter by language, e.g. rs, go, ts, py"),
    text("limit", "", "maximum symbols to return (default 20)"),
    text("project", ".", "target repository directory"),
    text("scope", "", "restrict search to a directory or file"),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn symbols(args: &[String]) -> i32 {
    let flags = match parse_query("symbols", "[flags] <query...>", SYMBOLS_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let query = flags.rest().join(" ");
    if query.trim().is_empty() {
        let _ = writeln!(io::stderr(), "missing symbol query");
        return 2;
    }
    let limit = match parse_positive_int("limit", flags.text("limit")) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut tool_args = Args::new();
    tool_args.insert("query".to_string(), Value::String(query));
    insert_non_empty(&mut tool_args, "kind", flags.text("kind"));
    insert_non_empty(&mut tool_args, "language", flags.text("language"));
    insert_non_empty(&mut tool_args, "scope", flags.text("scope"));
    if flags.flag("exported") {
        tool_args.insert("exported_only".to_string(), Value::Bool(true));
    }
    if flags.flag("body") {
        tool_args.insert("include_body".to_string(), Value::Bool(true));
    }
    if let Some(limit) = limit {
        tool_args.insert("limit".to_string(), Value::Number(limit.into()));
    }

    run_tool(
        "find_symbol",
        &tool_args,
        &QueryOpts::from_flags(&flags, false),
    )
}

const REFS_FLAGS: &[Spec] = &[
    text("file", "", "defining file path to disambiguate the symbol"),
    flag("json", false, "wrap output as JSON"),
    text(
        "kind",
        "",
        "usage kind: all (default), call, import, or reference",
    ),
    text("limit", "", "maximum references outside tests and in tests"),
    flag(
        "lsp",
        false,
        "use installed language servers for type-aware references; trusted projects only",
    ),
    flag(
        "lsp-restricted",
        false,
        "with --lsp, run language servers without network, credential files or extra variables",
    ),
    flag("no-tests", false, "exclude references inside test files"),
    text("project", ".", "target repository directory"),
    text("scope", "", "restrict search to a directory"),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn refs(args: &[String]) -> i32 {
    let flags = match parse_query("refs", "[flags] <symbol>", REFS_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let [symbol] = flags.rest() else {
        if flags.rest().is_empty() {
            let _ = writeln!(io::stderr(), "missing symbol name");
        } else {
            let _ = writeln!(
                io::stderr(),
                "expected one symbol name, got {}",
                flags.rest().len()
            );
        }
        return 2;
    };
    let limit = match parse_positive_int("limit", flags.text("limit")) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut tool_args = Args::new();
    tool_args.insert("symbol".to_string(), Value::String(symbol.clone()));
    insert_non_empty(&mut tool_args, "file_path", flags.text("file"));
    insert_non_empty(&mut tool_args, "scope", flags.text("scope"));
    insert_non_empty(&mut tool_args, "kind", flags.text("kind"));
    if flags.flag("no-tests") {
        tool_args.insert("include_tests".to_string(), Value::Bool(false));
    }
    if let Some(limit) = limit {
        tool_args.insert("limit".to_string(), Value::Number(limit.into()));
    }

    run_tool(
        "find_references",
        &tool_args,
        &QueryOpts::from_flags(&flags, true),
    )
}

const IMPACT_FLAGS: &[Spec] = &[
    text("depth", "", "call graph hops to follow (default 2)"),
    text("direction", "", "callers (default), callees, or both"),
    flag("json", false, "wrap output as JSON"),
    text("limit", "", "maximum entries per section"),
    flag(
        "lsp",
        false,
        "use installed language servers for type-aware callers; trusted projects only",
    ),
    flag(
        "lsp-restricted",
        false,
        "with --lsp, run language servers without network, credential files or extra variables",
    ),
    text("project", ".", "target repository directory"),
    text(
        "symbol",
        "",
        "symbol in the target file (or pass as second positional arg)",
    ),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn impact(args: &[String]) -> i32 {
    let flags = match parse_query("impact", "[flags] <file> [symbol]", IMPACT_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    let (file_path, pos_symbol) = match flags.rest() {
        [file] => (file.as_str(), None),
        [file, sym] => (file.as_str(), Some(sym.as_str())),
        [] => {
            let _ = writeln!(io::stderr(), "missing target file path");
            return 2;
        }
        other => {
            let _ = writeln!(
                io::stderr(),
                "expected <file> [symbol], got {} positional arguments",
                other.len()
            );
            return 2;
        }
    };
    if pos_symbol.is_some() && !flags.text("symbol").trim().is_empty() {
        let _ = writeln!(
            io::stderr(),
            "specify symbol either with --symbol or as a positional argument, not both"
        );
        return 2;
    }
    let depth = match parse_positive_int("depth", flags.text("depth")) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let limit = match parse_positive_int("limit", flags.text("limit")) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut tool_args = Args::new();
    tool_args.insert(
        "file_path".to_string(),
        Value::String(file_path.to_string()),
    );
    if let Some(sym) = pos_symbol {
        insert_non_empty(&mut tool_args, "symbol", sym);
    } else {
        insert_non_empty(&mut tool_args, "symbol", flags.text("symbol"));
    }
    insert_non_empty(&mut tool_args, "direction", flags.text("direction"));
    if let Some(depth) = depth {
        tool_args.insert("depth".to_string(), Value::Number(depth.into()));
    }
    if let Some(limit) = limit {
        tool_args.insert("limit".to_string(), Value::Number(limit.into()));
    }

    run_tool(
        "analyze_impact",
        &tool_args,
        &QueryOpts::from_flags(&flags, true),
    )
}

const REVIEW_FLAGS: &[Spec] = &[
    text("from", "", "base ref or range a..b (default HEAD)"),
    flag("json", false, "wrap output as JSON"),
    flag(
        "lsp",
        false,
        "use installed language servers for caller checks; trusted projects only",
    ),
    flag(
        "lsp-restricted",
        false,
        "with --lsp, run language servers without network, credential files or extra variables",
    ),
    flag(
        "no-analysis",
        false,
        "skip heuristic security/quality checks on changed lines",
    ),
    text("project", ".", "target repository directory"),
    text(
        "to",
        "",
        "target ref (omit or WORKTREE for uncommitted changes)",
    ),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn review(args: &[String]) -> i32 {
    let flags = match parse_query("review", "[flags]", REVIEW_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    if let Some(extra) = flags.rest().first() {
        let _ = writeln!(
            io::stderr(),
            "unexpected argument {} (use --from and --to to select refs)",
            util::quote(extra)
        );
        return 2;
    }

    let mut tool_args = Args::new();
    insert_non_empty(&mut tool_args, "from", flags.text("from"));
    insert_non_empty(&mut tool_args, "to", flags.text("to"));
    if flags.flag("no-analysis") {
        tool_args.insert("include_analysis".to_string(), Value::Bool(false));
    }

    run_tool(
        "review_changes",
        &tool_args,
        &QueryOpts::from_flags(&flags, true),
    )
}

const MAP_FLAGS: &[Spec] = &[
    text("focus", "", "comma-separated files to rank toward"),
    flag("json", false, "wrap output as JSON"),
    text("max-files", "", "maximum files to include (default 40)"),
    text("project", ".", "target repository directory"),
    text("scope", "", "restrict map to a directory"),
    text("tokens", "", "token budget (default 3000)"),
    flag("verbose", false, "debug logging to stderr"),
];

pub(crate) fn map(args: &[String]) -> i32 {
    let flags = match parse_query("map", "[flags]", MAP_FLAGS, args) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    if let Some(extra) = flags.rest().first() {
        let _ = writeln!(
            io::stderr(),
            "unexpected argument {} (use --scope to map a subdirectory)",
            util::quote(extra)
        );
        return 2;
    }
    let max_tokens = match parse_positive_int("tokens", flags.text("tokens")) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let max_files = match parse_positive_int("max-files", flags.text("max-files")) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut tool_args = Args::new();
    insert_non_empty(&mut tool_args, "scope", flags.text("scope"));
    insert_non_empty(&mut tool_args, "focus_files", flags.text("focus"));
    if let Some(tokens) = max_tokens {
        tool_args.insert("max_tokens".to_string(), Value::Number(tokens.into()));
    }
    if let Some(files) = max_files {
        tool_args.insert("max_files".to_string(), Value::Number(files.into()));
    }

    run_tool(
        "get_repo_map",
        &tool_args,
        &QueryOpts::from_flags(&flags, false),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coerces_args_from_tool_schema() {
        assert_eq!(
            coerce_tool_arg("find_symbol", "limit", "15").unwrap(),
            json!(15)
        );
        assert_eq!(
            coerce_tool_arg("find_symbol", "query", "123").unwrap(),
            json!("123")
        );
        assert_eq!(
            coerce_tool_arg("find_symbol", "exported_only", "true").unwrap(),
            json!(true)
        );
        assert_eq!(
            coerce_tool_arg("search_codebase", "exclude", r#"["vendor","dist"]"#).unwrap(),
            json!(["vendor", "dist"])
        );
        assert_eq!(
            coerce_tool_arg("search_codebase", "exclude", "*_test.go").unwrap(),
            json!("*_test.go")
        );
        assert!(coerce_tool_arg("find_symbol", "limit", "abc").is_err());
        assert!(coerce_tool_arg("find_symbol", "exported_only", "maybe").is_err());
    }

    #[test]
    fn subcommands_validate_help_and_bad_arguments() {
        let to_vec = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(call(&to_vec(&["--help"])), 0);
        assert_eq!(search(&to_vec(&["--help"])), 0);
        assert_eq!(context(&to_vec(&["--help"])), 0);
        assert_eq!(symbols(&to_vec(&["--help"])), 0);
        assert_eq!(refs(&to_vec(&["--help"])), 0);
        assert_eq!(impact(&to_vec(&["--help"])), 0);
        assert_eq!(review(&to_vec(&["--help"])), 0);
        assert_eq!(map(&to_vec(&["--help"])), 0);

        assert_eq!(call(&to_vec(&[])), 2);
        assert_eq!(call(&to_vec(&["find_symbol", "not_a_pair"])), 2);
        assert_eq!(call(&to_vec(&["find_symbol", "--args", "[]"])), 2);
        assert_eq!(call(&to_vec(&["find_symbol", "limit=nope"])), 2);
        assert_eq!(search(&to_vec(&[])), 2);
        assert_eq!(search(&to_vec(&["--semantic", "--regex", "foo"])), 2);
        assert_eq!(search(&to_vec(&["--limit", "0", "foo"])), 2);
        assert_eq!(context(&to_vec(&[])), 2);
        assert_eq!(symbols(&to_vec(&[])), 2);
        assert_eq!(refs(&to_vec(&[])), 2);
        assert_eq!(refs(&to_vec(&["a", "b"])), 2);
        assert_eq!(impact(&to_vec(&[])), 2);
        assert_eq!(impact(&to_vec(&["a.rs", "Foo", "--symbol", "Bar"])), 2);
        assert_eq!(review(&to_vec(&["stray"])), 2);
        assert_eq!(map(&to_vec(&["stray"])), 2);
    }

    #[test]
    fn run_tool_to_emits_clean_stdout_and_json() {
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("store.rs"),
            "pub struct Store;\nimpl Store {\n    pub fn save(&self) -> usize { 1 }\n}\n",
        )
        .unwrap();
        let project = root.path().to_str().unwrap();
        let hist = Some(history.path().to_path_buf());

        let mut args = Args::new();
        args.insert("query".to_string(), json!("Store::save"));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_tool_to(
            "find_symbol",
            &args,
            &QueryOpts {
                project,
                json: false,
                verbose: false,
                lsp: false,
                lsp_restricted: false,
                history_dir: hist.clone(),
            },
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("save"), "{text}");
        assert!(text.contains("store.rs"), "{text}");

        // JSON envelope mode
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_tool_to(
            "find_symbol",
            &args,
            &QueryOpts {
                project,
                json: true,
                verbose: false,
                lsp: false,
                lsp_restricted: false,
                history_dir: hist.clone(),
            },
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        let envelope: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(envelope["tool"], "find_symbol");
        assert_eq!(envelope["ok"], true);
        assert!(envelope["output"].as_str().unwrap().contains("store.rs"));

        // Unknown tool exits 1 and surfaces error
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_tool_to(
            "does_not_exist",
            &Args::new(),
            &QueryOpts {
                project,
                json: false,
                verbose: false,
                lsp: false,
                lsp_restricted: false,
                history_dir: hist,
            },
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        assert!(String::from_utf8(err).unwrap().contains("not found"));
    }
}
