//! The shape each method's params must have. A mismatch is reported in the
//! words clients have always seen, which name the type that was expected.

use super::json::Json;

pub(super) enum Shape {
    Text,
    Flag,
    Int,
    /// Any object; its contents are not checked.
    Opaque,
    /// An object with arbitrary values, whose numbers must fit a float.
    Free,
    /// Anything, but numbers must fit a float.
    Value,
    /// An object whose values are all strings.
    Strings(&'static Field),
    Object(&'static [Field]),
    List(&'static Field),
}

pub(super) struct Field {
    name: &'static str,
    at: &'static str,
    expected: &'static str,
    shape: Shape,
}

pub(super) struct Params {
    /// Where and what the params themselves are.
    at: &'static str,
    expected: &'static str,
    /// Where `_meta` is, for the methods that read it.
    meta: Option<&'static str>,
    fields: &'static [Field],
}

/// Why params were refused.
pub(super) struct Mismatch {
    pub code: i64,
    pub detail: String,
}

const fn field(
    name: &'static str,
    at: &'static str,
    expected: &'static str,
    shape: Shape,
) -> Field {
    Field {
        name,
        at,
        expected,
        shape,
    }
}

const ICON: &[Field] = &[
    field(
        "src",
        "Icon.params.clientInfo.icons.src",
        "string",
        Shape::Text,
    ),
    field(
        "mimeType",
        "Icon.params.clientInfo.icons.mimeType",
        "string",
        Shape::Text,
    ),
    field(
        "sizes",
        "Icon.params.clientInfo.icons.sizes",
        "[]string",
        Shape::List(&field(
            "",
            "Icon.params.clientInfo.icons.sizes",
            "string",
            Shape::Text,
        )),
    ),
    field(
        "theme",
        "Icon.params.clientInfo.icons.theme",
        "mcp.IconTheme",
        Shape::Text,
    ),
];

const IMPLEMENTATION: &[Field] = &[
    field(
        "name",
        "Implementation.params.clientInfo.name",
        "string",
        Shape::Text,
    ),
    field(
        "version",
        "Implementation.params.clientInfo.version",
        "string",
        Shape::Text,
    ),
    field(
        "title",
        "Implementation.params.clientInfo.title",
        "string",
        Shape::Text,
    ),
    field(
        "description",
        "Implementation.params.clientInfo.description",
        "string",
        Shape::Text,
    ),
    field(
        "websiteUrl",
        "Implementation.params.clientInfo.websiteUrl",
        "string",
        Shape::Text,
    ),
    field(
        "icons",
        "Implementation.params.clientInfo.icons",
        "[]mcp.Icon",
        Shape::List(&field(
            "",
            "Implementation.params.clientInfo.icons",
            "mcp.Icon",
            Shape::Object(ICON),
        )),
    ),
];

const CAPABILITIES: &[Field] = &[
    field(
        "experimental",
        "ClientCapabilities.params.capabilities.experimental",
        "map[string]interface {}",
        Shape::Free,
    ),
    field(
        "extensions",
        "ClientCapabilities.params.capabilities.extensions",
        "map[string]interface {}",
        Shape::Free,
    ),
    field(
        "roots",
        "ClientCapabilities.params.capabilities.roots",
        r#"struct { ListChanged bool "json:\"listChanged,omitempty\"" }"#,
        Shape::Object(&[field(
            "listChanged",
            ".params.capabilities.roots.listChanged",
            "bool",
            Shape::Flag,
        )]),
    ),
    field(
        "sampling",
        "ClientCapabilities.params.capabilities.sampling",
        "mcp.SamplingCapability",
        Shape::Object(&[
            field(
                "context",
                "SamplingCapability.params.capabilities.sampling.context",
                "struct {}",
                Shape::Opaque,
            ),
            field(
                "tools",
                "SamplingCapability.params.capabilities.sampling.tools",
                "struct {}",
                Shape::Opaque,
            ),
        ]),
    ),
    field(
        "elicitation",
        "ClientCapabilities.params.capabilities.elicitation",
        "mcp.ElicitationCapability",
        Shape::Object(&[
            field(
                "form",
                "ElicitationCapability.params.capabilities.elicitation.form",
                "struct {}",
                Shape::Opaque,
            ),
            field(
                "url",
                "ElicitationCapability.params.capabilities.elicitation.url",
                "struct {}",
                Shape::Opaque,
            ),
        ]),
    ),
    field(
        "tasks",
        "ClientCapabilities.params.capabilities.tasks",
        "mcp.TasksCapability",
        Shape::Object(&[
            field(
                "list",
                "TasksCapability.params.capabilities.tasks.list",
                "struct {}",
                Shape::Opaque,
            ),
            field(
                "cancel",
                "TasksCapability.params.capabilities.tasks.cancel",
                "struct {}",
                Shape::Opaque,
            ),
            field(
                "requests",
                "TasksCapability.params.capabilities.tasks.requests",
                "mcp.TaskRequestsCapability",
                Shape::Object(&[field(
                    "tools",
                    "TaskRequestsCapability.params.capabilities.tasks.requests.tools",
                    r#"struct { Call *struct {} "json:\"call,omitempty\"" }"#,
                    Shape::Opaque,
                )]),
            ),
        ]),
    ),
];

pub(super) const INITIALIZE: Params = Params {
    at: "InitializeRequest.params",
    expected: "mcp.InitializeParams",
    meta: None,
    fields: &[
        field(
            "protocolVersion",
            "InitializeParams.params.protocolVersion",
            "string",
            Shape::Text,
        ),
        field(
            "capabilities",
            "InitializeParams.params.capabilities",
            "mcp.ClientCapabilities",
            Shape::Object(CAPABILITIES),
        ),
        field(
            "clientInfo",
            "InitializeParams.params.clientInfo",
            "mcp.Implementation",
            Shape::Object(IMPLEMENTATION),
        ),
    ],
};

pub(super) const PING: Params = Params {
    at: "PingRequest.Request.params",
    expected: "mcp.RequestParams",
    meta: Some("RequestParams.Request.params._meta"),
    fields: &[],
};

const CURSOR: &[Field] = &[field(
    "cursor",
    "PaginatedParams.PaginatedRequest.params.cursor",
    "mcp.Cursor",
    Shape::Text,
)];

const fn paginated(at: &'static str) -> Params {
    Params {
        at,
        expected: "mcp.PaginatedParams",
        meta: Some("PaginatedParams.PaginatedRequest.params._meta"),
        fields: CURSOR,
    }
}

pub(super) const LIST_TOOLS: Params = paginated("ListToolsRequest.PaginatedRequest.params");
pub(super) const LIST_RESOURCES: Params = paginated("ListResourcesRequest.PaginatedRequest.params");
pub(super) const LIST_TEMPLATES: Params =
    paginated("ListResourceTemplatesRequest.PaginatedRequest.params");
pub(super) const LIST_PROMPTS: Params = paginated("ListPromptsRequest.PaginatedRequest.params");

pub(super) const READ_RESOURCE: Params = Params {
    at: "ReadResourceRequest.params",
    expected: "mcp.ReadResourceParams",
    meta: Some("ReadResourceParams.params._meta"),
    fields: &[
        field(
            "uri",
            "ReadResourceParams.params.uri",
            "string",
            Shape::Text,
        ),
        field(
            "arguments",
            "ReadResourceParams.params.arguments",
            "map[string]interface {}",
            Shape::Free,
        ),
        field(
            "requestState",
            "ReadResourceParams.params.MultiRoundTripParams.requestState",
            "string",
            Shape::Text,
        ),
        field(
            "inputResponses",
            "ReadResourceParams.params.MultiRoundTripParams.inputResponses",
            "mcp.InputResponses",
            Shape::Opaque,
        ),
    ],
};

pub(super) const SUBSCRIBE: Params = Params {
    at: "SubscribeRequest.params",
    expected: "mcp.SubscribeParams",
    meta: None,
    fields: &[field(
        "uri",
        "SubscribeParams.params.uri",
        "string",
        Shape::Text,
    )],
};

pub(super) const UNSUBSCRIBE: Params = Params {
    at: "UnsubscribeRequest.params",
    expected: "mcp.UnsubscribeParams",
    meta: None,
    fields: &[field(
        "uri",
        "UnsubscribeParams.params.uri",
        "string",
        Shape::Text,
    )],
};

pub(super) const GET_PROMPT: Params = Params {
    at: "GetPromptRequest.params",
    expected: "mcp.GetPromptParams",
    meta: Some("GetPromptParams.params._meta"),
    fields: &[
        field("name", "GetPromptParams.params.name", "string", Shape::Text),
        field(
            "arguments",
            "GetPromptParams.params.arguments",
            "map[string]string",
            Shape::Strings(&field(
                "",
                "GetPromptParams.params.arguments",
                "string",
                Shape::Text,
            )),
        ),
        field(
            "requestState",
            "GetPromptParams.params.MultiRoundTripParams.requestState",
            "string",
            Shape::Text,
        ),
        field(
            "inputResponses",
            "GetPromptParams.params.MultiRoundTripParams.inputResponses",
            "mcp.InputResponses",
            Shape::Opaque,
        ),
    ],
};

pub(super) const CALL_TOOL: Params = Params {
    at: "CallToolRequest.params",
    expected: "mcp.params",
    meta: Some("CallToolRequest.params._meta"),
    fields: &[
        field("name", "CallToolRequest.params.name", "string", Shape::Text),
        field(
            "arguments",
            "CallToolRequest.params",
            "float64",
            Shape::Value,
        ),
        field(
            "task",
            "CallToolRequest.params.task",
            "mcp.TaskParams",
            Shape::Object(&[field(
                "ttl",
                "CallToolRequest.params.task.ttl",
                "int64",
                Shape::Int,
            )]),
        ),
        field(
            "requestState",
            "CallToolRequest.params.MultiRoundTripParams.requestState",
            "string",
            Shape::Text,
        ),
        field(
            "inputResponses",
            "CallToolRequest.params.MultiRoundTripParams.inputResponses",
            "mcp.InputResponses",
            Shape::Opaque,
        ),
    ],
};

pub(super) const LISTEN: Params = Params {
    at: "SubscriptionsListenRequest.params",
    expected: "mcp.SubscriptionsListenParams",
    meta: Some("SubscriptionsListenParams.params._meta"),
    fields: &[field(
        "notifications",
        "SubscriptionsListenParams.params.notifications",
        "mcp.SubscriptionFilter",
        Shape::Object(&[
            field(
                "toolsListChanged",
                "SubscriptionFilter.params.notifications.toolsListChanged",
                "bool",
                Shape::Flag,
            ),
            field(
                "promptsListChanged",
                "SubscriptionFilter.params.notifications.promptsListChanged",
                "bool",
                Shape::Flag,
            ),
            field(
                "resourcesListChanged",
                "SubscriptionFilter.params.notifications.resourcesListChanged",
                "bool",
                Shape::Flag,
            ),
            field(
                "resourceSubscriptions",
                "SubscriptionFilter.params.notifications.resourceSubscriptions",
                "[]string",
                Shape::List(&field(
                    "",
                    "SubscriptionFilter.params.notifications.resourceSubscriptions",
                    "string",
                    Shape::Text,
                )),
            ),
        ]),
    )],
};

/// Whether a value can be the client capabilities a request carries in `_meta`.
pub(super) fn valid_capabilities(value: &Json) -> bool {
    match value {
        Json::Object(members) => check_members(members, CAPABILITIES).is_ok(),
        _ => false,
    }
}

/// Checks `params` for `method`. Absent and null params are always accepted.
pub(super) fn check(method: &str, params: Option<&Json>, schema: &Params) -> Result<(), Mismatch> {
    let mismatch = |code: i64, why: String| Mismatch {
        code,
        detail: format!("unparsable {method} request: {why}"),
    };
    let members = match params {
        None | Some(Json::Null) => return Ok(()),
        Some(Json::Object(members)) => members,
        Some(other) => {
            let code = match other {
                Json::Array(_) => -32602,
                _ => -32600,
            };
            return Err(mismatch(
                code,
                wrong(other.kind(), schema.at, schema.expected),
            ));
        }
    };
    if let Some(at) = schema.meta {
        match params.and_then(|p| p.get("_meta")) {
            None | Some(Json::Null | Json::Object(_)) => {}
            Some(other) => {
                let why = wrong(other.kind(), at, "map[string]json.RawMessage");
                return Err(mismatch(-32602, why));
            }
        }
    }
    check_members(members, schema.fields).map_err(|why| mismatch(-32602, why))
}

fn wrong(kind: &str, at: &str, expected: &str) -> String {
    format!("json: cannot unmarshal {kind} into Go struct field {at} of type {expected}")
}

/// Members are checked in document order, and names match ignoring case.
fn check_members(members: &[(String, Json)], fields: &[Field]) -> Result<(), String> {
    for (name, value) in members {
        if let Some(field) = fields.iter().find(|f| f.name.eq_ignore_ascii_case(name)) {
            check_value(value, field)?;
        }
    }
    Ok(())
}

fn check_value(value: &Json, field: &Field) -> Result<(), String> {
    let refused = || Err(wrong(value.kind(), field.at, field.expected));
    match (&field.shape, value) {
        (_, Json::Null) => Ok(()),
        (Shape::Text, Json::String(_)) | (Shape::Flag, Json::Bool(_)) => Ok(()),
        (Shape::Int, Json::Number(literal)) if literal.parse::<i64>().is_ok() => Ok(()),
        (Shape::Int, Json::Number(literal)) => Err(wrong(
            &format!("number {literal}"),
            field.at,
            field.expected,
        )),
        (Shape::Opaque, Json::Object(_)) => Ok(()),
        (Shape::Free, Json::Object(_)) => check_numbers(value, field.at),
        (Shape::Value, _) => check_numbers(value, field.at),
        (Shape::Strings(each), Json::Object(members)) => members
            .iter()
            .try_for_each(|(_, value)| check_value(value, each)),
        (Shape::Object(fields), Json::Object(members)) => check_members(members, fields),
        (Shape::List(each), Json::Array(items)) => {
            items.iter().try_for_each(|item| check_value(item, each))
        }
        _ => refused(),
    }
}

/// Numbers too large for a float are refused.
fn check_numbers(value: &Json, at: &str) -> Result<(), String> {
    // Iterative: the value may be nested thousands deep.
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Json::Number(literal) if literal.parse::<f64>().is_ok_and(f64::is_infinite) => {
                return Err(wrong(&format!("number {literal}"), at, "float64"));
            }
            Json::Array(items) => pending.extend(items.iter().rev()),
            Json::Object(members) => pending.extend(members.iter().rev().map(|m| &m.1)),
            _ => {}
        }
    }
    Ok(())
}
