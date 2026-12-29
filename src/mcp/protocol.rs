//! JSON-RPC and MCP message handling, everything short of running a tool or
//! reading a resource. Replies, error codes, and their wording are those of
//! the previous implementation.

use std::collections::HashSet;

use chrono::NaiveDate;
use serde_json::{Map, Value};

use super::json::{self, Json};
use super::schema;
use super::{prompts, resources, tools, ToolResult, INSTRUCTIONS, SERVER_NAME, VERSION};

/// Revisions negotiated by `initialize`, newest first.
const HANDSHAKE_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The first revision without a handshake: each request names its version.
const STATELESS_VERSION: &str = "2026-07-28";
const REMOVED_WHEN_STATELESS: [&str; 7] = [
    "initialize",
    "ping",
    "logging/setLevel",
    "resources/subscribe",
    "resources/unsubscribe",
    "tasks/list",
    "tasks/result",
];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const RESOURCE_NOT_FOUND: i64 = -32002;
const UNSUPPORTED_VERSION: i64 = -32022;

/// Member names that must be spelled exactly and appear once.
const MESSAGE_MEMBERS: [&str; 6] = ["jsonrpc", "id", "method", "params", "result", "error"];
const PARAMS_MEMBERS: [&str; 23] = [
    "_meta",
    "argument",
    "arguments",
    "capabilities",
    "clientInfo",
    "context",
    "cursor",
    "inputResponses",
    "level",
    "message",
    "name",
    "notifications",
    "progress",
    "progressToken",
    "protocolVersion",
    "reason",
    "ref",
    "requestId",
    "requestState",
    "task",
    "taskId",
    "total",
    "uri",
];

/// A request that is waiting for its reply.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub id: Json,
    /// Made under a revision without a handshake, which changes result shapes.
    pub stateless: bool,
}

/// What one line of input calls for.
pub(crate) enum Action {
    Nothing,
    Send(Vec<Json>),
    CallTool {
        request: Request,
        name: &'static str,
        arguments: Map<String, Value>,
    },
    ReadResource {
        request: Request,
        uri: &'static str,
    },
    /// The client no longer wants the reply to the request with this id.
    Cancel(Json),
}

/// A failed request: code, message, and optional data.
struct Refusal {
    code: i64,
    message: String,
    data: Option<Json>,
}

impl Refusal {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Refusal {
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl From<schema::Mismatch> for Refusal {
    fn from(mismatch: schema::Mismatch) -> Self {
        Refusal::new(mismatch.code, mismatch.detail)
    }
}

fn envelope(id: Json, key: &str, body: Json) -> Json {
    Json::object([("jsonrpc", "2.0".into()), ("id", id), (key, body)])
}

fn failure(id: Json, refusal: Refusal) -> Json {
    let mut error = vec![
        ("code".to_string(), Json::Number(refusal.code.to_string())),
        ("message".to_string(), refusal.message.into()),
    ];
    if let Some(data) = refusal.data {
        error.push(("data".to_string(), data));
    }
    envelope(id, "error", Json::Object(error))
}

fn refuse(id: Json, code: i64, message: &str) -> Action {
    Action::Send(vec![failure(id, Refusal::new(code, message))])
}

fn server_info() -> Json {
    Json::object([("name", SERVER_NAME.into()), ("version", VERSION.into())])
}

/// The `_meta` every stateless result starts with.
fn result_meta() -> (String, Json) {
    let meta = Json::object([("io.modelcontextprotocol/serverInfo", server_info())]);
    ("_meta".to_string(), meta)
}

fn complete() -> (String, Json) {
    ("resultType".to_string(), "complete".into())
}

/// The reply to a list or read request, which may be cached by nobody.
fn cacheable(request: &Request, members: Vec<(&str, Json)>) -> Json {
    let mut result = Vec::new();
    if request.stateless {
        result.push(result_meta());
        result.push(complete());
        result.push(("ttlMs".to_string(), Json::from(0)));
        result.push(("cacheScope".to_string(), "private".into()));
    }
    result.extend(members.into_iter().map(|(k, v)| (k.to_string(), v)));
    envelope(request.id.clone(), "result", Json::Object(result))
}

pub(crate) fn tool_reply(request: Request, outcome: ToolResult) -> Json {
    let text = Json::object([("type", "text".into()), ("text", outcome.text.into())]);
    let mut result = Vec::new();
    if request.stateless {
        result.push(result_meta());
    }
    result.push(("content".to_string(), Json::Array(vec![text])));
    if outcome.is_error {
        result.push(("isError".to_string(), true.into()));
    }
    if request.stateless {
        result.push(complete());
    }
    envelope(request.id, "result", Json::Object(result))
}

/// The reply to `resources/read`: the MIME type and text, or why not.
pub(crate) fn resource_reply(
    request: Request,
    uri: &str,
    outcome: Result<(&'static str, String), String>,
) -> Json {
    match outcome {
        Err(why) => failure(request.id, Refusal::new(INTERNAL_ERROR, why)),
        Ok((mime, text)) => {
            let content = Json::object([
                ("uri", uri.into()),
                ("mimeType", mime.into()),
                ("text", text.into()),
            ]);
            cacheable(&request, vec![("contents", Json::Array(vec![content]))])
        }
    }
}

/// The reply to a line longer than the transport reads.
pub(crate) fn oversized_reply(limit: usize) -> Json {
    let why = format!("Parse error: message is longer than {limit} bytes");
    failure(Json::Null, Refusal::new(PARSE_ERROR, why))
}

/// The reply to a request refused because too many wait for a worker already.
pub(crate) fn busy_reply(request: Request) -> Json {
    let why = "Server busy: too many requests are waiting; try again once some have been answered";
    failure(request.id, Refusal::new(INTERNAL_ERROR, why))
}

/// Decides what to do with one line.
pub(crate) fn receive(line: &[u8], core_only: bool) -> Action {
    let Some(message) = json::parse(line) else {
        return refuse(Json::Null, PARSE_ERROR, "Parse error");
    };
    let members: &[(String, Json)] = match &message {
        Json::Object(members) => members,
        Json::Null => &[],
        _ => return refuse(Json::Null, PARSE_ERROR, "Failed to parse message"),
    };

    // The envelope is read first, matching names regardless of case.
    let (mut version, mut method) = ("", "");
    let (mut id, mut result, mut error) = (None, &Json::Null, &Json::Null);
    for (name, value) in members {
        match MESSAGE_MEMBERS.iter().find(|m| same_name(name, m)) {
            Some(&field @ ("jsonrpc" | "method")) => match value {
                Json::String(text) if field == "jsonrpc" => version = text,
                Json::String(text) => method = text,
                Json::Null => {}
                _ => return refuse(Json::Null, PARSE_ERROR, "Failed to parse message"),
            },
            Some(&"id") => id = Some(value),
            Some(&"result") => result = value,
            Some(&"error") => error = value,
            _ => {}
        }
    }

    let id = match id {
        None => None,
        Some(Json::Null) => Some(Json::Null),
        Some(Json::String(text)) => Some(Json::String(text.clone())),
        Some(Json::Number(literal)) => Some(Json::Number(number_id(literal))),
        Some(_) => return refuse(Json::Null, INVALID_REQUEST, "Invalid request id"),
    };
    let reply_id = || id.clone().unwrap_or(Json::Null);
    if let Err(why) = check_names(members, &MESSAGE_MEMBERS, "") {
        return refuse(reply_id(), INVALID_REQUEST, &why);
    }
    if version != "2.0" {
        return refuse(reply_id(), INVALID_REQUEST, "Invalid JSON-RPC version");
    }
    // Replies to requests we never make.
    if *result != Json::Null || (method.is_empty() && *error != Json::Null) {
        return Action::Nothing;
    }
    let params = message.get("params");
    match id {
        None if method == "notifications/cancelled" => cancellation(params),
        None => match params {
            None | Some(Json::Null | Json::Object(_)) => Action::Nothing,
            Some(_) => refuse(Json::Null, PARSE_ERROR, "Failed to parse notification"),
        },
        Some(Json::Null) => refuse(Json::Null, INVALID_REQUEST, "Invalid request id"),
        Some(id) => match request(id.clone(), method, params, core_only) {
            Ok(action) => action,
            Err(refusal) => Action::Send(vec![failure(id, refusal)]),
        },
    }
}

/// The request a `notifications/cancelled` names. One that names none is
/// ignored, as notifications get no reply.
fn cancellation(params: Option<&Json>) -> Action {
    match params.and_then(|p| p.get("requestId")) {
        Some(Json::String(text)) => Action::Cancel(Json::String(text.clone())),
        // Written the way the reply would echo it.
        Some(Json::Number(literal)) => Action::Cancel(Json::Number(number_id(literal))),
        _ => Action::Nothing,
    }
}

/// Whether two member names are equal when case is ignored. The long s and the
/// Kelvin sign fold to `s` and `k`.
fn same_name(a: &str, b: &str) -> bool {
    let fold = |c: char| match c {
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        c => c.to_ascii_lowercase(),
    };
    a.chars().map(fold).eq(b.chars().map(fold))
}

/// Rejects repeated members and members that differ from a defined name only in
/// case, in document order, looking inside `params`.
fn check_names(members: &[(String, Json)], defined: &[&str], prefix: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for (name, value) in members {
        let full = format!("{prefix}{name}");
        if defined.contains(&name.as_str()) {
            if !seen.insert(name.as_str()) {
                return Err(format!("duplicate member {}", crate::util::quote(&full)));
            }
        } else if let Some(exact) = defined.iter().find(|d| same_name(name, d)) {
            return Err(format!(
                "member {} is not the defined name {}",
                crate::util::quote(&full),
                crate::util::quote(&format!("{prefix}{exact}")),
            ));
        }
        if let (true, "params", Json::Object(inner)) = (prefix.is_empty(), name.as_str(), value) {
            check_names(inner, &PARAMS_MEMBERS, "params.")?;
        }
    }
    Ok(())
}

/// A numeric id as it is echoed: integers stay exact, other numbers take the
/// shortest form of their float value.
fn number_id(literal: &str) -> String {
    if !literal.contains(['.', 'e', 'E']) {
        return match literal {
            "-0" => "0".to_string(),
            other => other.to_string(),
        };
    }
    match exact_integer(literal) {
        Some(Some(integer)) => return integer.to_string(),
        Some(None) => return literal.to_string(), // too large to rewrite
        None => {}
    }
    let Ok(float) = literal.parse::<f64>() else {
        return literal.to_string();
    };
    const LIMIT: f64 = 9.223_372_036_854_776e18;
    if !float.is_finite() {
        literal.to_string()
    } else if float.fract() == 0.0 && (-LIMIT..LIMIT).contains(&float) {
        (float as i64).to_string()
    } else if float.abs() < 1e-6 {
        format!("{float:e}")
    } else {
        float.to_string()
    }
}

/// For a literal that denotes a whole number: its value, if it fits `i64`.
/// `None` for one with a fractional part.
fn exact_integer(literal: &str) -> Option<Option<i64>> {
    let (negative, rest) = match literal.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, literal),
    };
    let (mantissa, exponent) = rest.split_once(['e', 'E']).unwrap_or((rest, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits = format!("{whole}{fraction}");
    let huge = if exponent.starts_with('-') {
        i64::MIN / 2
    } else {
        i64::MAX / 2
    };
    let mut exponent = exponent
        .parse::<i64>()
        .unwrap_or(huge)
        .clamp(-1 << 40, 1 << 40)
        - i64::try_from(fraction.len()).ok()?;
    while digits.ends_with('0') {
        digits.pop();
        exponent += 1;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(Some(0));
    }
    let zeros = usize::try_from(exponent).ok()?;
    if digits.len().saturating_add(zeros) > 19 {
        return Some(None);
    }
    let sign = if negative { "-" } else { "" };
    Some(format!("{sign}{digits}{}", "0".repeat(zeros)).parse().ok())
}

/// The version of a request made without a handshake.
fn stateless_version(params: Option<&Json>) -> Option<&str> {
    let version = params?
        .get("_meta")?
        .get("io.modelcontextprotocol/protocolVersion")?
        .as_str()?;
    let shaped = version.len() == 10
        && version.bytes().enumerate().all(|(at, c)| match at {
            4 | 7 => c == b'-',
            _ => c.is_ascii_digit(),
        });
    let dated = shaped && NaiveDate::parse_from_str(version, "%Y-%m-%d").is_ok();
    (dated && version >= STATELESS_VERSION).then_some(version)
}

fn request(
    id: Json,
    method: &str,
    params: Option<&Json>,
    core_only: bool,
) -> Result<Action, Refusal> {
    let version = stateless_version(params);
    let request = Request {
        id,
        stateless: version.is_some(),
    };
    if let Some(version) = version {
        admit_stateless(method, params, version)?;
    }
    let check = |schema| schema::check(method, params, schema).map_err(Refusal::from);
    let send = |reply| Ok(Action::Send(vec![reply]));
    let plain = |result: Json| {
        Ok(Action::Send(vec![envelope(
            request.id.clone(),
            "result",
            result,
        )]))
    };
    let text_param = |name: &str| params.and_then(|p| p.get(name)).and_then(Json::as_str);

    match method {
        "initialize" => {
            check(&schema::INITIALIZE)?;
            plain(initialize_result(text_param("protocolVersion")))
        }
        "ping" => {
            check(&schema::PING)?;
            plain(Json::Object(Vec::new()))
        }
        "server/discover" | "subscriptions/listen" if version.is_none() => Err(Refusal::new(
            METHOD_NOT_FOUND,
            format!(
                "{} requires protocol version {STATELESS_VERSION} or later",
                crate::util::quote(method)
            ),
        )),
        "server/discover" => send(cacheable(&request, discovery())),
        "subscriptions/listen" => {
            check(&schema::LISTEN)?;
            Ok(Action::Send(listen(&request, params)))
        }
        "logging/setLevel" => Err(Refusal::new(METHOD_NOT_FOUND, "logging not supported")),
        "completion/complete" => Err(Refusal::new(METHOD_NOT_FOUND, "completions not supported")),
        "resources/subscribe" => {
            check(&schema::SUBSCRIBE)?;
            Err(Refusal::new(
                METHOD_NOT_FOUND,
                "resources subscribe not supported",
            ))
        }
        "resources/unsubscribe" => {
            check(&schema::UNSUBSCRIBE)?;
            Err(Refusal::new(
                METHOD_NOT_FOUND,
                "resources unsubscribe not supported",
            ))
        }
        "tasks/get" | "tasks/list" | "tasks/result" | "tasks/cancel" => {
            Err(Refusal::new(METHOD_NOT_FOUND, "tasks not supported"))
        }
        "tools/list" => {
            check(&schema::LIST_TOOLS)?;
            let mut listed = tools::listing();
            if core_only {
                listed.retain(|(name, _)| tools::CORE_TOOLS.contains(name));
            }
            let tools = page(listed, text_param("cursor"))?;
            send(cacheable(&request, vec![("tools", Json::Array(tools))]))
        }
        "resources/list" => {
            check(&schema::LIST_RESOURCES)?;
            let listed = page(resources::listing(), text_param("cursor"))?;
            send(cacheable(
                &request,
                vec![("resources", Json::Array(listed))],
            ))
        }
        "resources/templates/list" => {
            check(&schema::LIST_TEMPLATES)?;
            let none = page(Vec::new(), text_param("cursor"))?;
            send(cacheable(
                &request,
                vec![("resourceTemplates", Json::Array(none))],
            ))
        }
        "prompts/list" => {
            check(&schema::LIST_PROMPTS)?;
            let listed = page(prompts::listing(), text_param("cursor"))?;
            send(cacheable(&request, vec![("prompts", Json::Array(listed))]))
        }
        "resources/read" => {
            check(&schema::READ_RESOURCE)?;
            let uri = text_param("uri").unwrap_or_default();
            match resources::URIS.iter().find(|known| **known == uri) {
                Some(uri) => Ok(Action::ReadResource { request, uri }),
                None => Err(Refusal::new(
                    if request.stateless {
                        INVALID_PARAMS
                    } else {
                        RESOURCE_NOT_FOUND
                    },
                    format!("handler not found for resource URI '{uri}': resource not found"),
                )),
            }
        }
        "prompts/get" => {
            check(&schema::GET_PROMPT)?;
            let name = text_param("name").unwrap_or_default();
            let argument = |key: &str| {
                let arguments = params.and_then(|p| p.get("arguments"));
                arguments
                    .and_then(|a| a.get(key))
                    .and_then(Json::as_str)
                    .unwrap_or_default()
            };
            let Some((description, text)) = prompts::render(name, argument) else {
                let why = format!("prompt '{name}' not found: prompt not found");
                return Err(Refusal::new(INVALID_PARAMS, why));
            };
            send(prompt_reply(&request, description, text))
        }
        "tools/call" => {
            check(&schema::CALL_TOOL)?;
            let name = text_param("name").unwrap_or_default();
            let Some(name) = tools::find(name) else {
                let why = format!("tool '{name}' not found: tool not found");
                return Err(Refusal::new(INVALID_PARAMS, why));
            };
            let arguments = params.and_then(|p| p.get("arguments"));
            Ok(Action::CallTool {
                request,
                name,
                arguments: tool_arguments(arguments),
            })
        }
        _ => Err(Refusal::new(
            METHOD_NOT_FOUND,
            format!("Method {method} not found"),
        )),
    }
}

/// The extra conditions on a request made without a handshake.
fn admit_stateless(method: &str, params: Option<&Json>, version: &str) -> Result<(), Refusal> {
    const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
    let capabilities = params
        .and_then(|p| p.get("_meta"))
        .and_then(|m| m.get(CAPABILITIES));
    if !capabilities.is_some_and(schema::valid_capabilities) {
        let why = format!("missing or invalid _meta field {CAPABILITIES}");
        return Err(Refusal::new(INVALID_PARAMS, why));
    }
    if version != STATELESS_VERSION {
        let mut supported = vec![STATELESS_VERSION];
        supported.extend(HANDSHAKE_VERSIONS);
        return Err(Refusal {
            code: UNSUPPORTED_VERSION,
            message: format!(
                "unsupported protocol version: {} (supported: [{}])",
                crate::util::quote(version),
                supported.join(" ")
            ),
            data: Some(Json::object([
                ("supported", Json::strings(&supported)),
                ("requested", version.into()),
            ])),
        });
    }
    if REMOVED_WHEN_STATELESS.contains(&method) {
        let why = format!(
            "{} was removed in protocol version {STATELESS_VERSION}",
            crate::util::quote(method)
        );
        return Err(Refusal::new(METHOD_NOT_FOUND, why));
    }
    Ok(())
}

fn capabilities() -> Json {
    // The lists never change while the server runs.
    let listed = || Json::object([("listChanged", false.into())]);
    Json::object([
        ("prompts", listed()),
        ("resources", listed()),
        ("tools", listed()),
    ])
}

fn initialize_result(requested: Option<&str>) -> Json {
    let negotiated = match requested {
        None | Some("") => "2025-03-26",
        Some(asked) => HANDSHAKE_VERSIONS
            .into_iter()
            .find(|v| *v == asked)
            .unwrap_or(HANDSHAKE_VERSIONS[0]),
    };
    Json::object([
        ("protocolVersion", negotiated.into()),
        ("capabilities", capabilities()),
        ("serverInfo", server_info()),
        ("instructions", INSTRUCTIONS.into()),
    ])
}

fn discovery() -> Vec<(&'static str, Json)> {
    let mut supported = vec![STATELESS_VERSION];
    supported.extend(HANDSHAKE_VERSIONS);
    vec![
        ("supportedVersions", Json::strings(&supported)),
        ("capabilities", capabilities()),
        ("instructions", INSTRUCTIONS.into()),
    ]
}

/// Acknowledges a subscription. The lists never change, so it ends at once.
fn listen(request: &Request, params: Option<&Json>) -> Vec<Json> {
    const ID: &str = "io.modelcontextprotocol/subscriptionId";
    let asked = params.and_then(|p| p.get("notifications"));
    let granted = [
        "toolsListChanged",
        "promptsListChanged",
        "resourcesListChanged",
    ]
    .into_iter()
    .filter(|kind| asked.and_then(|a| a.get(kind)) == Some(&Json::Bool(true)))
    .map(|kind| (kind.to_string(), Json::Bool(true)))
    .collect();
    let acknowledged = Json::object([
        ("jsonrpc", "2.0".into()),
        ("method", "notifications/subscriptions/acknowledged".into()),
        (
            "params",
            Json::object([
                ("_meta", Json::object([(ID, request.id.clone())])),
                ("notifications", Json::Object(granted)),
            ]),
        ),
    ]);
    let meta = Json::object([
        ("io.modelcontextprotocol/serverInfo", server_info()),
        (ID, request.id.clone()),
    ]);
    let result = Json::object([("_meta", meta), ("resultType", "complete".into())]);
    vec![acknowledged, envelope(request.id.clone(), "result", result)]
}

fn prompt_reply(request: &Request, description: &str, text: String) -> Json {
    let content = Json::object([("type", "text".into()), ("text", text.into())]);
    let message = Json::object([("role", "user".into()), ("content", content)]);
    let mut result = Vec::new();
    if request.stateless {
        result.push(result_meta());
        result.push(complete());
    }
    result.push(("description".to_string(), description.into()));
    result.push(("messages".to_string(), Json::Array(vec![message])));
    envelope(request.id.clone(), "result", Json::Object(result))
}

/// The items after the one the cursor names. `items` are sorted by name.
fn page(items: Vec<(&str, Json)>, cursor: Option<&str>) -> Result<Vec<Json>, Refusal> {
    let after = match cursor {
        None | Some("") => None,
        Some(cursor) => Some(decode_base64(cursor).map_err(|at| {
            Refusal::new(
                INVALID_PARAMS,
                format!("illegal base64 data at input byte {at}"),
            )
        })?),
    };
    Ok(items
        .into_iter()
        .filter(|(name, _)| {
            after
                .as_ref()
                .is_none_or(|a| name.as_bytes() > a.as_slice())
        })
        .map(|(_, item)| item)
        .collect())
}

/// Padded standard base64 that ignores line breaks. The error is the offset of
/// the first bad byte.
fn decode_base64(text: &str) -> Result<Vec<u8>, usize> {
    let input = text.as_bytes();
    let line_break = |c: &u8| matches!(c, b'\n' | b'\r');
    let skip_breaks = |mut at: usize| {
        while input.get(at).is_some_and(line_break) {
            at += 1;
        }
        at
    };
    let mut out = Vec::new();
    let mut at = 0;
    let (mut bits, mut count) = (0u32, 0usize);
    loop {
        at = skip_breaks(at);
        let Some(&c) = input.get(at) else {
            return match count {
                0 => Ok(out),
                _ => Err(at - count),
            };
        };
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' if count >= 2 => {
                let mut end = skip_breaks(at + 1);
                if count == 2 {
                    match input.get(end) {
                        None => return Err(input.len()),
                        Some(b'=') => end = skip_breaks(end + 1),
                        Some(_) => return Err(end - 1),
                    }
                }
                if end < input.len() {
                    return Err(end);
                }
                let decoded = (bits << (6 * (4 - count))).to_be_bytes();
                out.extend_from_slice(&decoded[1..count]);
                return Ok(out);
            }
            _ => return Err(at),
        };
        at += 1;
        bits = bits << 6 | u32::from(value);
        count += 1;
        if count == 4 {
            out.extend_from_slice(&bits.to_be_bytes()[1..]);
            (bits, count) = (0, 0);
        }
    }
}

/// The arguments of a tool call. Tools read scalars and lists of strings, so
/// an object, or anything nested, is not copied: an empty object stands for it,
/// which a tool can tell apart from an argument that was not given.
fn tool_arguments(arguments: Option<&Json>) -> Map<String, Value> {
    let Some(Json::Object(members)) = arguments else {
        return Map::new();
    };
    members
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Json::Bool(flag) => Value::Bool(*flag),
                Json::String(text) => Value::String(text.clone()),
                Json::Number(literal) => literal.parse().map(Value::Number).unwrap_or(Value::Null),
                Json::Array(items) => Value::Array(
                    items
                        .iter()
                        .map(|item| match item {
                            Json::String(text) => Value::String(text.clone()),
                            _ => Value::Null,
                        })
                        .collect(),
                ),
                Json::Object(_) => Value::Object(Map::new()),
                Json::Null => Value::Null,
            };
            (name.clone(), value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replies(line: &str) -> Vec<String> {
        match receive(line.as_bytes(), false) {
            Action::Send(replies) => replies.iter().map(Json::encode).collect(),
            Action::Nothing => Vec::new(),
            Action::CallTool { .. } | Action::ReadResource { .. } => panic!("deferred: {line}"),
            Action::Cancel(_) => Vec::new(),
        }
    }

    fn one(line: &str) -> String {
        let mut replies = replies(line);
        assert_eq!(replies.len(), 1, "{line}: {replies:?}");
        replies.remove(0)
    }

    fn error(line: &str) -> (i64, String) {
        let reply: Value = serde_json::from_str(&one(line)).unwrap();
        (
            reply["error"]["code"].as_i64().unwrap(),
            reply["error"]["message"].as_str().unwrap().to_string(),
        )
    }

    #[test]
    fn versions_are_negotiated() {
        for (asked, answered) in [
            ("\"2024-11-05\"", "2024-11-05"),
            ("\"2025-03-26\"", "2025-03-26"),
            ("\"2025-06-18\"", "2025-06-18"),
            ("\"2025-11-25\"", "2025-11-25"),
            ("\"2026-07-28\"", "2025-11-25"),
            ("\"2099-01-01\"", "2025-11-25"),
            ("\"\"", "2025-03-26"),
            ("null", "2025-03-26"),
        ] {
            let reply = one(&format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":{asked}}}}}"#
            ));
            let want = format!(r#""protocolVersion":"{answered}""#);
            assert!(reply.contains(&want), "{asked}: {reply}");
        }
    }

    #[test]
    fn malformed_messages() {
        for (line, code, message) in [
            ("{bad", -32700, "Parse error"),
            ("", -32700, "Parse error"),
            (r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#, -32700, "Failed to parse message"),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":5}"#,
                -32700,
                "Failed to parse message",
            ),
            ("null", -32600, "Invalid JSON-RPC version"),
            (r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#, -32600, "Invalid request id"),
            (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, -32600, "Invalid request id"),
            (r#"{"jsonrpc":"2.0","id":1}"#, -32601, "Method  not found"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#, -32601, "Method nope not found"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"ping","Params":{}}"#, -32600, "member \"Params\" is not the defined name \"params\""),
            (r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"name":1,"name":2}}"#, -32600, "duplicate member \"params.name\""),
            (r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":[]}"#, -32700, "Failed to parse notification"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":"x"}"#, -32600, "unparsable ping request: json: cannot unmarshal string into Go struct field PingRequest.Request.params of type mcp.RequestParams"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":5,"_meta":5}}"#, -32602, "unparsable tools/call request: json: cannot unmarshal number into Go struct field CallToolRequest.params._meta of type map[string]json.RawMessage"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"nope"}}"#, -32602, "tool 'nope' not found: tool not found"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{}}"#, -32002, "handler not found for resource URI '': resource not found"),
            (r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"cursor":"abc"}}"#, -32602, "illegal base64 data at input byte 0"),
        ] {
            assert_eq!(error(line), (code, message.to_string()), "{line}");
        }
        for silent in [
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"create_session"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1}}"#,
        ] {
            assert_eq!(replies(silent), Vec::<String>::new(), "{silent}");
        }
    }

    #[test]
    fn ids_are_echoed() {
        for (sent, echoed) in [
            ("7", "7"),
            ("-0", "0"),
            ("123456789012345678901", "123456789012345678901"),
            ("1.50", "1.5"),
            ("1e2", "100"),
            ("9007199254740993.0", "9007199254740993"),
            ("1E19", "1E19"),
            ("0.00000015", "1.5e-7"),
            ("1.0e-6", "0.000001"),
            ("1234567890123456789.5", "1234567890123456768"),
            ("1e400", "1e400"),
            ("\"<a>\"", "\"\\u003ca\\u003e\""),
        ] {
            let reply = one(&format!(
                r#"{{"jsonrpc":"2.0","id":{sent},"method":"ping"}}"#
            ));
            assert_eq!(
                reply,
                format!(r#"{{"jsonrpc":"2.0","id":{echoed},"result":{{}}}}"#)
            );
        }
    }

    #[test]
    fn requests_without_a_handshake() {
        let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;
        let line = |method: &str| {
            format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{{meta}}}}}"#)
        };
        assert_eq!(
            error(&line("ping")),
            (
                -32601,
                "\"ping\" was removed in protocol version 2026-07-28".into()
            )
        );
        let listed = one(&line("prompts/list"));
        assert!(listed
            .contains(r#""resultType":"complete","ttlMs":0,"cacheScope":"private","prompts":["#));
        assert!(one(&line("server/discover")).contains(r#""supportedVersions":["2026-07-28","#));
        assert_eq!(replies(&line("subscriptions/listen")).len(), 2);
        let later = line("ping").replace("2026-07-28", "2027-01-01");
        assert_eq!(error(&later).0, -32022);
        let unnamed = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#;
        assert_eq!(error(unnamed).0, -32602);
    }

    #[test]
    fn cursors() {
        assert_eq!(decode_base64("cG9zdA=="), Ok(b"post".to_vec()));
        assert_eq!(decode_base64("YWI=\n"), Ok(b"ab".to_vec()));
        for (bad, at) in [
            ("YQ", 0),
            ("abc", 0),
            ("YWJj*", 4),
            ("YWJjZA", 4),
            ("!!", 0),
        ] {
            assert_eq!(decode_base64(bad), Err(at), "{bad}");
        }
    }

    #[test]
    fn cancellations_name_the_request_as_its_reply_would() {
        let cancelled = |params: &str| {
            let line =
                format!("{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\"{params}}}");
            match receive(line.as_bytes(), false) {
                Action::Cancel(id) => Some(id.encode()),
                Action::Nothing => None,
                _ => panic!("answered: {line}"),
            }
        };
        let named = |id: &str| cancelled(&format!(",\"params\":{{\"requestId\":{id}}}"));
        assert_eq!(named("7").as_deref(), Some("7"));
        assert_eq!(named("7.0").as_deref(), Some("7"));
        assert_eq!(named("\"7\"").as_deref(), Some("\"7\""));
        for params in ["", ",\"params\":{}", ",\"params\":[7]"] {
            assert_eq!(cancelled(params), None, "{params}");
        }
        assert_eq!(named("null"), None);
    }
}
