//! The protocol surface, driven one scripted line at a time.
//!
//! `serve` takes its streams as arguments, so a test needs no process, no pipe and no
//! waiting: a `Cursor` in, a `Vec` out. The backend is a recorder, not the real use
//! cases — these tests are about what the protocol asks and how it answers, so the
//! documents are whatever the fake was told to return.
//!
//! Every test parses each output line, which makes a stray print or a reply split
//! across lines fail the test that produced it instead of passing quietly.

use std::cell::RefCell;
use std::io::{self, Cursor, Write};

use quorgi_mcp::tools::{INSTRUCTIONS, TOOLS};
use quorgi_mcp::{Backend, ServerInfo, ToolError, serve};
use serde_json::{Value, json};

/// A document shaped like `accounts list --json`.
const LIST: &str = r#"{"accounts":[{"id":"deepseek-main"}]}"#;
/// A document shaped like `get --json`.
const GET: &str = r#"{"schema_version":4,"accounts":{"deepseek-main":{"status":"ok"}}}"#;
/// A document shaped like `refresh --json`.
const REFRESH: &str = r#"{"schema_version":4,"accounts":{"deepseek-main":{"status":"ok"}}}"#;

const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    ListAccounts,
    GetUsage(Option<String>),
    RefreshUsage(Option<String>),
}

#[derive(Clone, Copy)]
enum Answer {
    Document(&'static str),
    Failure {
        message: &'static str,
        data: Option<&'static str>,
    },
}

/// A backend that records how it was called and answers with what the test chose.
struct Fake {
    calls: RefCell<Vec<Call>>,
    list: Answer,
    get: Answer,
    refresh: Answer,
}

impl Fake {
    fn new() -> Self {
        Self::with(
            Answer::Document(LIST),
            Answer::Document(GET),
            Answer::Document(REFRESH),
        )
    }

    fn with(list: Answer, get: Answer, refresh: Answer) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            list,
            get,
            refresh,
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }
}

impl Backend for Fake {
    fn list_accounts(&self) -> Result<String, ToolError> {
        self.calls.borrow_mut().push(Call::ListAccounts);
        respond(self.list)
    }

    fn get_usage(&self, account: Option<&str>) -> Result<String, ToolError> {
        self.calls
            .borrow_mut()
            .push(Call::GetUsage(account.map(str::to_owned)));
        respond(self.get)
    }

    fn refresh_usage(&self, account: Option<&str>) -> Result<String, ToolError> {
        self.calls
            .borrow_mut()
            .push(Call::RefreshUsage(account.map(str::to_owned)));
        respond(self.refresh)
    }
}

fn respond(answer: Answer) -> Result<String, ToolError> {
    match answer {
        Answer::Document(document) => Ok(document.to_owned()),
        Answer::Failure { message, data } => Err(match data {
            Some(data) => ToolError::with_data(message, data.to_owned()),
            None => ToolError::new(message),
        }),
    }
}

fn info() -> ServerInfo {
    ServerInfo {
        name: "quorgi".to_owned(),
        version: "0.1.0".to_owned(),
    }
}

fn drive(input: &[u8], fake: &Fake) -> Vec<Value> {
    let mut output = Vec::new();
    serve(Cursor::new(input), &mut output, fake, &info()).expect("the script runs to the end");
    lines(&output)
}

/// Puts each message on its own line, the way a host would.
fn play(messages: &[Value], fake: &Fake) -> Vec<Value> {
    let mut input = String::new();
    for message in messages {
        input.push_str(&message.to_string());
        input.push('\n');
    }
    drive(input.as_bytes(), fake)
}

/// Splits the output into messages. Whatever is not one JSON message per line fails
/// here, which is the same rule the host applies.
fn lines(output: &[u8]) -> Vec<Value> {
    let text = std::str::from_utf8(output).expect("the server writes UTF-8");
    text.lines()
        .map(|line| serde_json::from_str(line).expect("every output line is one JSON message"))
        .collect()
}

fn request(id: Value, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn modern(params: Value) -> Value {
    modern_at(json!("2026-07-28"), params)
}

fn modern_at(version: Value, params: Value) -> Value {
    let mut params = params
        .as_object()
        .cloned()
        .expect("the test builds params as an object");
    params.insert(
        "_meta".to_owned(),
        json!({
            VERSION_KEY: version,
            CAPABILITIES_KEY: {},
        }),
    );
    Value::Object(params)
}

#[test]
fn the_legacy_lifecycle_echoes_versions_and_answers_every_tool() {
    let fake = Fake::new();
    let versions = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

    let mut messages: Vec<Value> = versions
        .iter()
        .enumerate()
        .map(|(position, version)| {
            request(
                json!(position as i64 + 1),
                "initialize",
                json!({
                    "protocolVersion": version,
                    "capabilities": {},
                    "clientInfo": { "name": "test-host", "version": "1.0.0" },
                }),
            )
        })
        .collect();
    messages.push(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    messages.push(request(json!(5), "ping", json!({})));
    messages.push(request(json!(6), "tools/list", json!({})));
    messages.push(request(
        json!(7),
        "tools/call",
        json!({ "name": "list_accounts" }),
    ));
    messages.push(request(
        json!(8),
        "tools/call",
        json!({ "name": "get_usage", "arguments": { "account": "deepseek-main" } }),
    ));
    messages.push(request(
        json!(9),
        "tools/call",
        json!({ "name": "refresh_usage" }),
    ));

    let answers = play(&messages, &fake);

    assert_eq!(
        answers.len(),
        9,
        "one answer per request and none for the notification"
    );
    for (position, answer) in answers.iter().enumerate() {
        assert_eq!(answer["id"], json!(position as i64 + 1));
        assert_eq!(answer["jsonrpc"], "2.0");
    }

    for (position, version) in versions.iter().enumerate() {
        let result = &answers[position]["result"];
        assert_eq!(
            result["protocolVersion"], *version,
            "a supported version is echoed"
        );
        assert_eq!(result["capabilities"]["tools"]["listChanged"], false);
        assert_eq!(result["serverInfo"]["name"], "quorgi");
        assert_eq!(result["serverInfo"]["version"], "0.1.0");
        assert_eq!(result["instructions"], INSTRUCTIONS);
    }

    assert_eq!(
        answers[4]["result"],
        json!({}),
        "ping answers an empty object"
    );

    let listed = answers[5]["result"]["tools"]
        .as_array()
        .expect("tools is an array");
    let names: Vec<&str> = listed
        .iter()
        .map(|tool| tool["name"].as_str().expect("a tool name"))
        .collect();
    let expected: Vec<&str> = TOOLS.iter().map(|tool| tool.name).collect();
    assert_eq!(names, expected, "the table is listed in its own order");
    for tool in listed {
        assert!(tool["description"].is_string());
        assert_eq!(
            tool["inputSchema"]["type"], "object",
            "every tool takes a JSON object"
        );
    }

    assert_eq!(answers[6]["result"]["content"][0]["type"], "text");
    assert_eq!(answers[6]["result"]["content"][0]["text"], LIST);
    assert_eq!(
        answers[6]["result"]["structuredContent"],
        serde_json::from_str::<Value>(LIST).expect("valid JSON")
    );
    assert_eq!(answers[7]["result"]["content"][0]["text"], GET);
    assert_eq!(answers[8]["result"]["content"][0]["text"], REFRESH);
    for success in &answers[6..] {
        assert!(success["result"].get("isError").is_none());
    }

    assert_eq!(
        fake.calls(),
        vec![
            Call::ListAccounts,
            Call::GetUsage(Some("deepseek-main".to_owned())),
            Call::RefreshUsage(None),
        ]
    );

    for answer in &answers {
        for field in ["resultType", "_meta", "ttlMs", "cacheScope"] {
            assert!(
                answer["result"].get(field).is_none(),
                "a legacy result does not carry {field}"
            );
        }
    }
}

#[test]
fn modern_requests_are_answered_without_a_handshake_and_carry_the_modern_fields() {
    let fake = Fake::new();
    let answers = play(
        &[
            request(json!(1), "server/discover", modern(json!({}))),
            request(json!(2), "tools/list", modern(json!({}))),
            request(
                json!(3),
                "tools/call",
                modern(json!({ "name": "get_usage", "arguments": { "account": "deepseek-main" } })),
            ),
        ],
        &fake,
    );

    assert_eq!(answers.len(), 3);
    for (position, answer) in answers.iter().enumerate() {
        let result = &answer["result"];
        assert_eq!(
            result["resultType"], "complete",
            "answer {position} is complete"
        );
        assert_eq!(result["_meta"][SERVER_INFO_KEY]["name"], "quorgi");
        assert_eq!(result["_meta"][SERVER_INFO_KEY]["version"], "0.1.0");
    }

    let discovered = &answers[0]["result"];
    assert_eq!(discovered["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(discovered["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(discovered["instructions"], INSTRUCTIONS);
    assert_eq!(discovered["ttlMs"], 0);
    assert_eq!(discovered["cacheScope"], "public");

    assert_eq!(answers[1]["result"]["ttlMs"], 0);
    assert_eq!(answers[1]["result"]["cacheScope"], "public");

    let called = &answers[2]["result"];
    assert!(
        called.get("ttlMs").is_none(),
        "a tool result is not a cacheable listing"
    );
    assert!(called.get("cacheScope").is_none());
    assert_eq!(called["content"][0]["text"], GET);

    assert_eq!(
        fake.calls(),
        vec![Call::GetUsage(Some("deepseek-main".to_owned()))]
    );
}

#[test]
fn requests_are_answered_in_arrival_order_with_no_session() {
    let fake = Fake::new();
    let answers = play(
        &[
            request(json!(1), "tools/list", json!({})),
            request(
                json!(2),
                "initialize",
                json!({ "protocolVersion": "2025-06-18" }),
            ),
            request(
                json!(3),
                "initialize",
                json!({ "protocolVersion": "2025-06-18" }),
            ),
            request(json!(4), "tools/list", modern(json!({}))),
        ],
        &fake,
    );

    assert_eq!(answers.len(), 4);
    assert_eq!(
        answers[0]["result"]["tools"]
            .as_array()
            .expect("a tool list")
            .len(),
        TOOLS.len(),
        "tools/list before initialize is answered"
    );
    assert_eq!(answers[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        answers[2]["result"]["protocolVersion"], "2025-06-18",
        "a second initialize is answered again"
    );
    assert_eq!(
        answers[3]["result"]["resultType"], "complete",
        "a modern request needs no handshake"
    );
}

#[test]
fn versions_fall_back_and_modern_mismatches_name_what_is_supported() {
    let fake = Fake::new();
    let answers = play(
        &[
            request(
                json!(1),
                "initialize",
                json!({ "protocolVersion": "1999-01-01" }),
            ),
            request(
                json!(2),
                "tools/list",
                modern_at(json!("1999-01-01"), json!({})),
            ),
            // A modern `_meta` without the capabilities every modern request must carry.
            request(
                json!(3),
                "tools/list",
                json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" } }),
            ),
            request(json!(4), "server/discover", json!({})),
            request(
                json!(5),
                "tools/list",
                modern_at(json!(20260728), json!({})),
            ),
        ],
        &fake,
    );

    assert_eq!(
        answers[0]["result"]["protocolVersion"], "2025-11-25",
        "an unknown legacy version falls back to the newest one we speak"
    );

    assert_eq!(answers[1]["error"]["code"], -32022);
    assert_eq!(
        answers[1]["error"]["message"],
        "Unsupported protocol version: 1999-01-01"
    );
    assert_eq!(
        answers[1]["error"]["data"],
        json!({ "supported": ["2026-07-28"], "requested": "1999-01-01" })
    );

    assert_eq!(answers[2]["error"]["code"], -32602);
    assert!(
        answers[2]["error"]["message"]
            .as_str()
            .expect("a message")
            .starts_with("Invalid params:"),
        "a missing required field is invalid params"
    );

    assert_eq!(answers[3]["error"]["code"], -32602);
    assert_eq!(
        answers[3]["error"]["message"],
        "Invalid params: params._meta is required"
    );

    assert_eq!(
        answers[4]["error"]["code"], -32602,
        "protocolVersion must be a string"
    );

    assert!(fake.calls().is_empty(), "no tool ran");
}

#[test]
fn every_malformed_message_is_answered_and_the_stream_continues() {
    let fake = Fake::new();
    let script = [
        "{",
        "\"hello\"",
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
        r#"{"jsonrpc":"1.0","id":"bad","method":"ping"}"#,
        r#"{"id":4,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":7}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"ping","params":"nope"}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#,
        // The client answering us, once successfully and once with an error.
        r#"{"jsonrpc":"2.0","id":10,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":11,"error":{"code":-1,"message":"client-side"}}"#,
        r#"{"jsonrpc":"2.0","id":12,"method":"ping"}"#,
    ]
    .join("\n");

    let mut input = script;
    input.push('\n');
    let answers = drive(input.as_bytes(), &fake);

    assert_eq!(answers.len(), 11, "two client responses get no answer");
    for answer in &answers {
        assert_eq!(answer["jsonrpc"], "2.0");
    }

    assert_eq!(answers[0]["error"]["code"], -32700);
    assert_eq!(answers[0]["id"], Value::Null);
    assert!(
        answers[0]["error"]["message"]
            .as_str()
            .expect("a message")
            .starts_with("Parse error:")
    );

    assert_eq!(
        answers[1]["error"]["code"], -32600,
        "a string is not a message"
    );
    assert_eq!(answers[1]["id"], Value::Null);

    assert_eq!(
        answers[2]["error"]["code"], -32600,
        "an array is not a message"
    );
    assert_eq!(answers[2]["id"], Value::Null);

    assert_eq!(answers[3]["error"]["code"], -32600);
    assert_eq!(
        answers[3]["id"], "bad",
        "a usable id is echoed in the error"
    );

    assert_eq!(
        answers[4]["error"]["code"], -32600,
        "jsonrpc may not be missing"
    );
    assert_eq!(answers[4]["id"], 4);

    assert_eq!(
        answers[5]["error"]["code"], -32600,
        "method must be a string"
    );
    assert_eq!(
        answers[6]["error"]["code"], -32600,
        "params must be structured"
    );
    assert_eq!(answers[6]["id"], 6);

    for answer in &answers[7..10] {
        assert_eq!(answer["error"]["code"], -32600);
        assert_eq!(
            answer["id"],
            Value::Null,
            "an id that cannot be echoed becomes null"
        );
    }

    assert_eq!(
        answers[10]["id"], 12,
        "the stream continued past every bad line"
    );
    assert_eq!(answers[10]["result"], json!({}));
}

#[test]
fn unknown_methods_tools_and_cursors_are_json_rpc_errors() {
    let fake = Fake::new();
    let answers = play(
        &[
            request(json!(1), "no/such", json!({})),
            request(
                json!(2),
                "tools/call",
                json!({ "arguments": { "account": "x" } }),
            ),
            request(json!(3), "tools/call", json!({ "name": "no_such_tool" })),
            request(json!(4), "tools/list", json!({ "cursor": "page-2" })),
        ],
        &fake,
    );

    assert_eq!(answers.len(), 4);
    assert_eq!(answers[0]["error"]["code"], -32601);
    assert_eq!(answers[0]["error"]["message"], "Method not found: no/such");
    assert_eq!(answers[1]["error"]["code"], -32602);
    assert_eq!(
        answers[1]["error"]["message"],
        "Invalid params: name must be a string"
    );
    assert_eq!(answers[2]["error"]["code"], -32602);
    assert_eq!(answers[2]["error"]["message"], "Unknown tool: no_such_tool");
    assert_eq!(answers[3]["error"]["code"], -32602);
    assert_eq!(
        answers[3]["error"]["message"],
        "Invalid params: unknown cursor"
    );
    assert!(fake.calls().is_empty(), "no tool ran");
}

#[test]
fn notifications_are_never_answered_and_do_not_shift_the_count() {
    let fake = Fake::new();
    let answers = play(
        &[
            request(json!(1), "ping", json!({})),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": 1, "reason": "user" },
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/something_unknown",
                "params": {},
            }),
            request(json!(2), "ping", json!({})),
        ],
        &fake,
    );

    assert_eq!(answers.len(), 2, "three notifications, no lines");
    assert_eq!(answers[0]["id"], 1);
    assert_eq!(answers[1]["id"], 2);
}

#[test]
fn bad_arguments_are_tool_errors_before_the_backend_is_called() {
    let fake = Fake::new();
    let answers = play(
        &[
            request(
                json!(1),
                "tools/call",
                json!({ "name": "get_usage", "arguments": [] }),
            ),
            request(
                json!(2),
                "tools/call",
                json!({ "name": "list_accounts", "arguments": { "account": "main" } }),
            ),
            request(
                json!(3),
                "tools/call",
                json!({ "name": "get_usage", "arguments": { "other": "main" } }),
            ),
            request(
                json!(4),
                "tools/call",
                json!({ "name": "get_usage", "arguments": { "account": 7 } }),
            ),
            request(
                json!(5),
                "tools/call",
                json!({ "name": "get_usage", "arguments": { "account": null } }),
            ),
        ],
        &fake,
    );

    let expected = [
        "`arguments` must be a JSON object",
        "list_accounts takes no arguments; got [\"account\"]",
        "unknown argument \"other\"; this tool takes only \"account\"",
        "argument \"account\" must be a string",
        "argument \"account\" must be a string",
    ];

    assert_eq!(answers.len(), expected.len());
    for (answer, message) in answers.iter().zip(expected) {
        assert_eq!(answer["result"]["isError"], true);
        assert_eq!(
            answer["result"]["content"]
                .as_array()
                .expect("content")
                .len(),
            1
        );
        assert_eq!(answer["result"]["content"][0]["text"], message);
        assert!(
            answer["result"].get("structuredContent").is_none(),
            "a tool error without a document has no structured content"
        );
    }

    assert!(
        fake.calls().is_empty(),
        "the backend is not called when the arguments are wrong"
    );
}

#[test]
fn a_backend_failure_keeps_its_document_only_when_it_has_one() {
    let fake = Fake::with(
        Answer::Document(LIST),
        Answer::Failure {
            message: "deepseek-main did not refresh: timed out",
            data: Some(GET),
        },
        Answer::Failure {
            message: "no account refreshed",
            data: None,
        },
    );
    let answers = play(
        &[
            request(
                json!(1),
                "tools/call",
                json!({ "name": "get_usage", "arguments": { "account": "deepseek-main" } }),
            ),
            request(json!(2), "tools/call", json!({ "name": "refresh_usage" })),
        ],
        &fake,
    );

    let with_data = &answers[0]["result"];
    assert_eq!(with_data["isError"], true);
    assert_eq!(
        with_data["content"][0]["text"],
        "deepseek-main did not refresh: timed out"
    );
    assert_eq!(
        with_data["content"][1]["text"], GET,
        "the document rides in a second text block"
    );
    assert_eq!(
        with_data["structuredContent"],
        serde_json::from_str::<Value>(GET).expect("valid JSON")
    );

    let without_data = &answers[1]["result"];
    assert_eq!(without_data["isError"], true);
    assert_eq!(
        without_data["content"].as_array().expect("content").len(),
        1
    );
    assert!(
        without_data.get("structuredContent").is_none(),
        "no document means no field, not a null one"
    );
}

#[test]
fn ids_come_back_unchanged_and_nothing_else_is_written() {
    let fake = Fake::new();
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":42,"method":"ping"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":"req-a","method":"ping"}"#,
        "\n",
    );

    let mut output = Vec::new();
    serve(Cursor::new(input.as_bytes()), &mut output, &fake, &info()).expect("the script runs");

    let text = std::str::from_utf8(&output).expect("the server writes UTF-8");
    assert_eq!(text.matches('\n').count(), 2, "one line per request");
    let answers = lines(&output);
    assert_eq!(answers[0]["id"], 42);
    assert_eq!(answers[1]["id"], "req-a");

    let mut empty = Vec::new();
    serve(Cursor::new(b""), &mut empty, &fake, &info()).expect("end of input is a clean exit");
    assert!(empty.is_empty(), "nothing is written for no input");
}

#[test]
fn framing_survives_bad_bytes_blank_lines_crlf_and_a_missing_newline() {
    let fake = Fake::new();
    let mut input = Vec::new();
    input.extend_from_slice(&[0xff, 0xfe, b'\n']);
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
    input.extend_from_slice(b"\n\r\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\r\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}");

    let answers = drive(&input, &fake);

    assert_eq!(answers.len(), 4, "the two blank lines are not messages");
    assert_eq!(
        answers[0]["error"]["code"], -32700,
        "a line that is not UTF-8 costs only itself"
    );
    assert_eq!(answers[0]["id"], Value::Null);
    assert_eq!(answers[1]["id"], 1);
    assert_eq!(answers[2]["id"], 2, "CRLF is read as the line inside it");
    assert_eq!(answers[3]["id"], 3, "the last line needs no newline");
}

/// Fails the write, as a host that closed its end of the pipe would.
struct Broken;

impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("the host closed the pipe"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Takes the bytes but fails the flush: the reply never reached the host.
struct Unflushed;

impl Write for Unflushed {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("the host closed the pipe"))
    }
}

#[test]
fn a_failing_output_ends_the_server_with_the_error() {
    let fake = Fake::new();
    let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";

    assert!(serve(Cursor::new(input), Broken, &fake, &info()).is_err());
    assert!(
        serve(Cursor::new(input), Unflushed, &fake, &info()).is_err(),
        "a reply is flushed, so a flush error is a write error"
    );
}

#[test]
fn a_backend_that_returns_broken_json_is_an_internal_error() {
    let fake = Fake::with(
        Answer::Document("not json"),
        Answer::Document(GET),
        Answer::Document(REFRESH),
    );
    let answers = play(
        &[request(
            json!(1),
            "tools/call",
            json!({ "name": "list_accounts" }),
        )],
        &fake,
    );

    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["error"]["code"], -32603);
    assert_eq!(
        answers[0]["error"]["message"],
        "Internal error: list_accounts returned a document that is not JSON"
    );
    assert!(
        answers[0].get("result").is_none(),
        "a backend bug is not a tool result"
    );
}
