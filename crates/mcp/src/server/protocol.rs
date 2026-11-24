//! What one line means and what to answer to it.
//!
//! A message is read as a [`Value`] and checked member by member rather than
//! deserialized into a typed request: every member may be absent, null, or of the
//! wrong JSON type, and the contract has its own answer for each. A struct with
//! `Option`s would flatten those cases into one and lose which was which.
//!
//! The era comes from the request itself and nothing else: the server keeps no
//! session, so a modern request is answered as modern even when no handshake came
//! before it, and a legacy request is answered as legacy even after one. Era changes
//! only the shape of a result — `resultType`, the server's name in `_meta`, and the
//! cache hints on the listing methods — never what a method means.

use std::fmt;

use serde_json::{Map, Value, json};

use crate::tools::{self, Tool};
use crate::{Backend, ServerInfo, ToolError};

/// The one version a request's `_meta` may claim, and the only one `server/discover`
/// offers. A dual-era server speaks exactly one modern revision.
const MODERN_VERSION: &str = "2026-07-28";
const PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// The versions a legacy `initialize` may echo back. The last is also the fallback:
/// a client asking for something we do not speak gets the newest legacy revision.
const LEGACY_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const LATEST_LEGACY_VERSION: &str = LEGACY_VERSIONS[3];

type Object = Map<String, Value>;

/// Which shape a result is written in. Decided per request, never remembered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    Legacy,
    Modern,
}

/// A message that names a method, carries an id, and is therefore answered.
struct Request {
    id: Value,
    method: String,
    params: Value,
}

/// What validation made of one message.
enum Incoming {
    /// A notification, or a response the client sent: nothing goes out.
    Silent,
    Request(Request),
    /// A JSON-RPC error, with the id that could be read from the message.
    Error {
        id: Value,
        error: RpcError,
    },
}

struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn parse(reason: impl fmt::Display) -> Self {
        Self {
            code: -32700,
            message: format!("Parse error: {reason}"),
            data: None,
        }
    }

    fn invalid_request(reason: impl fmt::Display) -> Self {
        Self {
            code: -32600,
            message: format!("Invalid request: {reason}"),
            data: None,
        }
    }

    fn invalid_params(reason: impl fmt::Display) -> Self {
        Self {
            code: -32602,
            message: format!("Invalid params: {reason}"),
            data: None,
        }
    }
}

/// Answers one framed line: `None` when the line asks for nothing, otherwise the
/// one message to write.
pub(crate) fn reply<B: Backend>(line: &[u8], backend: &B, info: &ServerInfo) -> Option<Value> {
    let message = match parse(line) {
        Ok(message) => message,
        Err(error) => return Some(error_response(Value::Null, error)),
    };

    match validate(message) {
        Incoming::Silent => None,
        Incoming::Error { id, error } => Some(error_response(id, error)),
        Incoming::Request(request) => Some(answer(&request, backend, info)),
    }
}

fn parse(line: &[u8]) -> Result<Value, RpcError> {
    // A line that is not UTF-8 is still one line: it costs itself and nothing after it.
    let text = std::str::from_utf8(line).map_err(RpcError::parse)?;
    serde_json::from_str(text).map_err(|error| RpcError::parse(short_reason(&error)))
}

/// serde_json says where it gave up; the client already knows, it wrote the line.
fn short_reason(error: &serde_json::Error) -> String {
    let reason = error.to_string();
    match reason.find(" at line ") {
        Some(at) => reason[..at].to_owned(),
        None => reason,
    }
}

fn validate(message: Value) -> Incoming {
    let Value::Object(object) = message else {
        // That includes an array: JSON-RPC batching was removed in 2025-06-18.
        return Incoming::Error {
            id: Value::Null,
            error: RpcError::invalid_request("not a JSON object"),
        };
    };

    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Incoming::Error {
            id: reply_id(&object),
            error: RpcError::invalid_request("jsonrpc must be \"2.0\""),
        };
    }

    // A response the client sends us is not a request: there is nothing to answer,
    // and reporting "method missing" would be noise about our own reply.
    if !object.contains_key("method")
        && (object.contains_key("result") || object.contains_key("error"))
    {
        return Incoming::Silent;
    }

    let method = match object.get("method").map(Value::as_str) {
        Some(Some(method)) => method,
        _ => {
            return Incoming::Error {
                id: reply_id(&object),
                error: RpcError::invalid_request("method must be a string"),
            };
        }
    };

    let params = match object.get("params") {
        None => Value::Null,
        Some(params @ (Value::Object(_) | Value::Array(_))) => params.clone(),
        Some(_) => {
            return Incoming::Error {
                id: reply_id(&object),
                error: RpcError::invalid_request("params must be an object or an array"),
            };
        }
    };

    let id = match object.get("id") {
        // No id is a notification: whatever the method is, it is not answered.
        None => return Incoming::Silent,
        Some(id @ (Value::String(_) | Value::Number(_))) => id.clone(),
        Some(_) => {
            return Incoming::Error {
                id: Value::Null,
                error: RpcError::invalid_request("id must be a string or a number"),
            };
        }
    };

    Incoming::Request(Request {
        id,
        method: method.to_owned(),
        params,
    })
}

/// The id an error can be addressed to: the request's own when it is one JSON-RPC
/// allows, `null` otherwise so the client can still match the failure to its line.
fn reply_id(object: &Object) -> Value {
    match object.get("id") {
        Some(id @ (Value::String(_) | Value::Number(_))) => id.clone(),
        _ => Value::Null,
    }
}

fn answer<B: Backend>(request: &Request, backend: &B, info: &ServerInfo) -> Value {
    let era = match era(&request.params, &request.method) {
        Ok(era) => era,
        Err(error) => return error_response(request.id.clone(), error),
    };

    match dispatch(request, backend, info) {
        Ok((body, cacheable)) => {
            result_response(request.id.clone(), shape(body, era, info, cacheable))
        }
        Err(error) => error_response(request.id.clone(), error),
    }
}

fn era(params: &Value, method: &str) -> Result<Era, RpcError> {
    let meta = params
        .as_object()
        .and_then(|params| params.get("_meta"))
        .and_then(Value::as_object)
        .filter(|meta| meta.contains_key(PROTOCOL_VERSION));

    let Some(meta) = meta else {
        // `server/discover` is how a modern client opens; a legacy reading of it
        // would have to answer with a version the client did not ask for.
        if method == "server/discover" {
            return Err(RpcError::invalid_params("params._meta is required"));
        }
        return Ok(Era::Legacy);
    };

    let Some(version) = meta.get(PROTOCOL_VERSION).and_then(Value::as_str) else {
        return Err(RpcError::invalid_params(format!(
            "params._meta[\"{PROTOCOL_VERSION}\"] must be a string"
        )));
    };

    // The spec says MUST, and an SDK client sends `{}` when it has no capabilities.
    if !matches!(meta.get(CLIENT_CAPABILITIES), Some(Value::Object(_))) {
        return Err(RpcError::invalid_params(format!(
            "params._meta[\"{CLIENT_CAPABILITIES}\"] must be an object"
        )));
    }

    if version != MODERN_VERSION {
        return Err(RpcError {
            code: -32022,
            message: format!("Unsupported protocol version: {version}"),
            data: Some(json!({ "supported": [MODERN_VERSION], "requested": version })),
        });
    }

    Ok(Era::Modern)
}

/// The result body of one method, and whether hosts may cache it.
fn dispatch<B: Backend>(
    request: &Request,
    backend: &B,
    info: &ServerInfo,
) -> Result<(Object, bool), RpcError> {
    match request.method.as_str() {
        "initialize" => Ok((initialize(&request.params, info), false)),
        "ping" => Ok((Object::new(), false)),
        "tools/list" => Ok((tool_list(&request.params)?, true)),
        "tools/call" => Ok((tool_call(&request.params, backend)?, false)),
        "server/discover" => Ok((discover(), true)),
        method => Err(RpcError {
            code: -32601,
            message: format!("Method not found: {method}"),
            data: None,
        }),
    }
}

fn initialize(params: &Value, info: &ServerInfo) -> Object {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested
        .filter(|version| LEGACY_VERSIONS.contains(version))
        .unwrap_or(LATEST_LEGACY_VERSION);

    let mut body = Object::new();
    body.insert("protocolVersion".to_owned(), json!(version));
    body.insert("capabilities".to_owned(), capabilities());
    body.insert("serverInfo".to_owned(), server_info(info));
    body.insert("instructions".to_owned(), json!(tools::INSTRUCTIONS));
    body
}

/// The tools, one page. There is no cursor, so a client offering one is confused
/// about which server it is talking to and is told so rather than given a repeat.
fn tool_list(params: &Value) -> Result<Object, RpcError> {
    if params.get("cursor").is_some_and(|cursor| !cursor.is_null()) {
        return Err(RpcError::invalid_params("unknown cursor"));
    }

    let tools: Vec<Value> = tools::TOOLS
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tools::input_schema(tool),
            })
        })
        .collect();

    let mut body = Object::new();
    body.insert("tools".to_owned(), Value::Array(tools));
    Ok(body)
}

fn discover() -> Object {
    let mut body = Object::new();
    body.insert("supportedVersions".to_owned(), json!([MODERN_VERSION]));
    body.insert("capabilities".to_owned(), capabilities());
    body.insert("instructions".to_owned(), json!(tools::INSTRUCTIONS));
    body
}

fn tool_call<B: Backend>(params: &Value, backend: &B) -> Result<Object, RpcError> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(RpcError::invalid_params("name must be a string"));
    };

    let Some(tool) = tools::TOOLS.iter().find(|tool| tool.name == name) else {
        return Err(RpcError {
            code: -32602,
            message: format!("Unknown tool: {name}"),
            data: None,
        });
    };

    // A bad argument is the model's mistake to read and correct, so it lands in the
    // result with `isError` rather than in a JSON-RPC error the model may never see.
    let outcome = match arguments(params, tool) {
        Ok(account) => invoke(backend, tool.name, account.as_deref()),
        Err(error) => Err(error),
    };

    tool_result(tool.name, outcome)
}

/// The one account argument a tool takes, or the reason the arguments are wrong.
fn arguments(params: &Value, tool: &Tool) -> Result<Option<String>, ToolError> {
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => None,
        Some(Value::Object(object)) => Some(object),
        Some(_) => return Err(ToolError::new("`arguments` must be a JSON object")),
    };

    match tool.argument {
        None => {
            if let Some(object) = arguments.filter(|object| !object.is_empty()) {
                let keys: Vec<&str> = object.keys().map(String::as_str).collect();
                let keys = serde_json::to_string(&keys).expect("a list of strings is JSON");
                return Err(ToolError::new(format!(
                    "{} takes no arguments; got {keys}",
                    tool.name
                )));
            }
            Ok(None)
        }
        Some(accepted) => {
            let Some(object) = arguments else {
                return Ok(None);
            };
            if let Some(key) = object.keys().find(|key| key.as_str() != accepted) {
                return Err(ToolError::new(format!(
                    "unknown argument \"{key}\"; this tool takes only \"{accepted}\""
                )));
            }
            match object.get(accepted) {
                None => Ok(None),
                Some(Value::String(account)) => Ok(Some(account.clone())),
                Some(_) => Err(ToolError::new(format!(
                    "argument \"{accepted}\" must be a string"
                ))),
            }
        }
    }
}

fn invoke<B: Backend>(backend: &B, tool: &str, account: Option<&str>) -> Result<String, ToolError> {
    match tool {
        "list_accounts" => backend.list_accounts(),
        "get_usage" => backend.get_usage(account),
        "refresh_usage" => backend.refresh_usage(account),
        // The tool table and the trait are written together; this arm keeps a future
        // table entry from silently calling the wrong use case.
        other => Err(ToolError::new(format!("no backend method for `{other}`"))),
    }
}

fn tool_result(tool: &str, outcome: Result<String, ToolError>) -> Result<Object, RpcError> {
    let mut body = Object::new();

    match outcome {
        Ok(document) => {
            // The text is the document byte for byte, so a host comparing a tool
            // answer to `quorgi get --json` sees no difference.
            let structured = document_value(tool, &document)?;
            body.insert("content".to_owned(), Value::Array(vec![text(&document)]));
            body.insert("structuredContent".to_owned(), structured);
        }
        Err(error) => {
            let mut content = vec![text(&error.message)];
            let mut structured = None;
            if let Some(data) = &error.data {
                content.push(text(data));
                structured = Some(document_value(tool, data)?);
            }
            body.insert("content".to_owned(), Value::Array(content));
            body.insert("isError".to_owned(), json!(true));
            // Only when there is a document: SDK clients reject explicit nulls.
            if let Some(structured) = structured {
                body.insert("structuredContent".to_owned(), structured);
            }
        }
    }

    Ok(body)
}

fn text(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn document_value(tool: &str, document: &str) -> Result<Value, RpcError> {
    serde_json::from_str(document).map_err(|_| RpcError {
        code: -32603,
        message: format!("Internal error: {tool} returned a document that is not JSON"),
        data: None,
    })
}

/// The fields every modern result carries, and the cache hints the listing methods
/// add: the tool table holds no user data, so a host may always ask again.
fn shape(mut body: Object, era: Era, info: &ServerInfo, cacheable: bool) -> Object {
    if era == Era::Legacy {
        return body;
    }

    body.insert("resultType".to_owned(), json!("complete"));

    let mut meta = Object::new();
    meta.insert(SERVER_INFO.to_owned(), server_info(info));
    body.insert("_meta".to_owned(), Value::Object(meta));

    if cacheable {
        body.insert("ttlMs".to_owned(), json!(0));
        body.insert("cacheScope".to_owned(), json!("public"));
    }

    body
}

fn capabilities() -> Value {
    json!({ "tools": { "listChanged": false } })
}

fn server_info(info: &ServerInfo) -> Value {
    json!({ "name": info.name, "version": info.version })
}

fn result_response(id: Value, result: Object) -> Value {
    let mut response = Object::new();
    response.insert("jsonrpc".to_owned(), json!("2.0"));
    response.insert("id".to_owned(), id);
    response.insert("result".to_owned(), Value::Object(result));
    Value::Object(response)
}

fn error_response(id: Value, error: RpcError) -> Value {
    let mut error_object = Object::new();
    error_object.insert("code".to_owned(), json!(error.code));
    error_object.insert("message".to_owned(), json!(error.message));
    if let Some(data) = error.data {
        error_object.insert("data".to_owned(), data);
    }

    let mut response = Object::new();
    response.insert("jsonrpc".to_owned(), json!("2.0"));
    response.insert("id".to_owned(), id);
    response.insert("error".to_owned(), Value::Object(error_object));
    Value::Object(response)
}
