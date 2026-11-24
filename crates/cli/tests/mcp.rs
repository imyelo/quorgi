//! `quorgi mcp` as a process: a scripted JSON-RPC host on one side of a pipe.
//!
//! Every case drives the real binary against a temporary `QUORGI_HOME`, a loopback stub
//! in place of the provider, and compares what a tool answered with what the CLI printed
//! for the same question in the same home. That is the point of the surface: one set of
//! use cases, two ways to ask.
//!
//! The two documents are compared with `age_secs` and `stale` removed, because those two
//! fields are computed from the instant the envelope is built: the CLI's run and the
//! tool's call are seconds apart by construction.

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use support::{McpSession, Server, envelope, run, temp_home};

/// The answer DeepSeek's balance endpoint gives, in the shape the adapter reads.
const BALANCE: &str = r#"{"is_available":true,"balance_infos":[
    {"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}
]}"#;

/// The provider's 401 envelope, in the shape its recorded failures carry.
const UNAUTHENTICATED: &str =
    r#"{"error":{"message":"provider rejected the access token","type":"authentication_error"}}"#;

/// The address a matching precondition expects.
const HOME_IP: &str = "203.0.113.7";
/// An address it does not match: the network the config distrusts.
const ELSEWHERE_IP: &str = "198.51.100.4";

/// One DeepSeek account pointing at the stub, with `preamble` before the account table.
fn write_deepseek(home: &Path, base_url: &str, preamble: &str) {
    fs::write(
        home.join("config.toml"),
        format!(
            concat!(
                "{preamble}\n",
                "[[accounts]]\n",
                "id = \"deepseek-main\"\n",
                "provider = \"deepseek\"\n",
                "credential = {{ kind = \"secret\", name = \"deepseek-main\" }}\n",
                "options = {{ base_url = \"{base_url}\" }}\n",
            ),
            preamble = preamble,
            base_url = base_url,
        ),
    )
    .expect("write config");
    fs::write(
        home.join("secrets.toml"),
        "deepseek-main = \"sk-test-key\"\n",
    )
    .expect("write secret store");
}

/// One enabled account and one disabled one, for the list.
fn write_list_config(home: &Path) {
    fs::write(
        home.join("config.toml"),
        concat!(
            "[[accounts]]\n",
            "id = \"deepseek-main\"\n",
            "provider = \"deepseek\"\n",
            "credential = { kind = \"secret\", name = \"deepseek-main\" }\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "enabled = false\n",
            "credential = { kind = \"file\", name = \"/tmp/auth.json\" }\n",
        ),
    )
    .expect("write config");
    fs::write(
        home.join("secrets.toml"),
        "deepseek-main = \"sk-test-key\"\n",
    )
    .expect("write secret store");
}

/// The `tools/call` parameters one tool takes.
fn call(name: &str, arguments: Value) -> Value {
    json!({"name": name, "arguments": arguments})
}

/// The document a tool result carries as the CLI prints it.
fn document(result: &Value) -> &str {
    result["content"][0]["text"]
        .as_str()
        .expect("one text document")
}

/// The document as a value, with the two fields computed from the clock set aside.
fn stable(mut value: Value) -> Value {
    for account in value["accounts"].as_array_mut().expect("an account list") {
        let object = account.as_object_mut().expect("an account object");
        object.remove("age_secs");
        object.remove("stale");
    }
    value
}

/// [`stable`] plus the observation time: two refreshes are two observations, so a test
/// that compares them compares the numbers they report and not when they were read.
fn without_observation(value: Value) -> Value {
    let mut value = stable(value);
    for account in value["accounts"].as_array_mut().expect("an account list") {
        account
            .as_object_mut()
            .expect("an account object")
            .remove("observed_at");
    }
    value
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).expect("a JSON document")
}

#[test]
fn list_accounts_answers_exactly_what_the_cli_lists() {
    let home = temp_home();
    write_list_config(home.path());

    let cli = run(home.path(), &["accounts", "list", "--json"]);
    assert_eq!(cli.code, 0, "{}", cli.stderr);

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let result = session.request("tools/call", call("list_accounts", json!({})));
    let (status, _, stderr) = session.close();

    assert!(status.success(), "stderr: {stderr}");
    let document = parsed(document(&result));
    assert_eq!(document, envelope(&cli), "one list, two ways to ask");
    assert_eq!(
        document["accounts"][1]["enabled"], false,
        "the disabled account is configured and listed"
    );
}

#[test]
fn get_usage_reads_the_snapshot_the_cli_wrote_without_asking_again() {
    let server = Server::start(BALANCE);
    let home = temp_home();
    write_deepseek(home.path(), &server.base_url(), "");

    let cli = run(home.path(), &["get", "--json"]);
    assert_eq!(cli.code, 0, "{}", cli.stderr);
    assert_eq!(server.hits(), 1, "the CLI refreshed once");

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let result = session.request("tools/call", call("get_usage", json!({})));
    let (status, _, stderr) = session.close();

    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(
        server.hits(),
        1,
        "the tool answered from the snapshot the CLI wrote"
    );
    assert_eq!(stable(parsed(document(&result))), stable(envelope(&cli)));
    assert_eq!(result["structuredContent"], parsed(document(&result)));
}

#[test]
fn refresh_usage_answers_exactly_what_the_cli_refresh_prints() {
    let server = Server::start(BALANCE);
    let home = temp_home();
    write_deepseek(
        home.path(),
        &server.base_url(),
        "[providers.deepseek]\nmin_interval_secs = 0",
    );

    let cli = run(home.path(), &["refresh", "--json"]);
    assert_eq!(cli.code, 0, "{}", cli.stderr);
    let hits = server.hits();

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let result = session.request("tools/call", call("refresh_usage", json!({})));
    let (status, _, stderr) = session.close();

    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(
        server.hits(),
        hits + 1,
        "an explicit refresh reaches the provider"
    );
    // Two refreshes are two observations: only the numbers they report can agree.
    assert_eq!(
        without_observation(parsed(document(&result))),
        without_observation(envelope(&cli))
    );

    // The snapshot the tool wrote is the one the CLI reads back, byte for byte once the
    // clock-derived fields are set aside.
    let read = run(home.path(), &["get", "--cached-only", "--json"]);
    assert_eq!(read.code, 0, "{}", read.stderr);
    assert_eq!(stable(parsed(document(&result))), stable(envelope(&read)));
}

#[test]
fn a_refused_refresh_is_an_error_with_its_document_and_get_usage_is_not() {
    let server = Server::with_status(401, UNAUTHENTICATED);
    let home = temp_home();
    write_deepseek(home.path(), &server.base_url(), "");

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let refreshed = session.request("tools/call", call("refresh_usage", json!({})));

    assert_eq!(refreshed["isError"], true);
    let reason = refreshed["content"][0]["text"]
        .as_str()
        .expect("the reason is the first text block");
    assert!(
        reason.contains("deepseek-main") && reason.contains("unauthenticated"),
        "the reason names the account and its status: {reason}"
    );
    let structured = refreshed["structuredContent"].clone();
    assert_eq!(structured["accounts"][0]["status"], "unauthenticated");
    assert!(
        structured["accounts"][0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("access token")),
        "the reason travels with the numbers: {structured}"
    );
    assert_eq!(
        parsed(
            refreshed["content"][1]["text"]
                .as_str()
                .expect("the document is the second text block")
        ),
        structured,
        "the text and the structured document are one document"
    );

    let read = session.request("tools/call", call("get_usage", json!({})));
    let (status, _, stderr) = session.close();
    assert!(status.success(), "stderr: {stderr}");

    assert!(
        read.get("isError").is_none() || read["isError"] == false,
        "a read of a failed snapshot is still an answer: {read}"
    );
    assert_eq!(
        read["structuredContent"]["accounts"][0]["status"], "unauthenticated",
        "and it says how the last refresh went"
    );
}

#[test]
fn a_mismatched_precondition_holds_the_refresh_and_asks_nobody() {
    let provider = Server::start(BALANCE);
    let echo = Server::start(ELSEWHERE_IP);
    let home = temp_home();
    write_deepseek(
        home.path(),
        &provider.base_url(),
        &format!(
            "[providers.deepseek]\nmin_interval_secs = 0\n\n\
             [precondition.public_ip]\nexpect = \"{HOME_IP}\"\nendpoint = \"{}\"\n",
            echo.base_url()
        ),
    );

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let refused = session.request("tools/call", call("refresh_usage", json!({})));
    let (status, _, stderr) = session.close();

    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(refused["isError"], true, "the refresh did not happen");
    assert_eq!(
        refused["structuredContent"]["accounts"][0]["status"], "held",
        "and the snapshot says so"
    );
    assert_eq!(
        provider.hits(),
        0,
        "a held refresh issues no provider request"
    );
    assert_eq!(echo.hits(), 1, "one verdict serves the invocation");
}

#[test]
fn stdout_carries_responses_only_and_verbose_diagnostics_reach_stderr() {
    let server = Server::start(BALANCE);
    let home = temp_home();
    write_deepseek(home.path(), &server.base_url(), "");

    let mut session = McpSession::start(home.path(), &["mcp", "--verbose"]);
    session.request("tools/call", call("list_accounts", json!({})));
    session.request("tools/call", call("get_usage", json!({})));
    let (status, lines, stderr) = session.close();

    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(lines.len(), 2, "one line per request: {lines:?}");
    for line in &lines {
        let message: Value = serde_json::from_str(line).expect("every stdout line is JSON");
        assert_eq!(message["jsonrpc"], "2.0", "{message}");
        assert!(
            message.get("result").is_some() || message.get("error").is_some(),
            "stdout carries responses, not diagnostics: {message}"
        );
        assert!(
            !line.contains("diag:"),
            "a diagnostic never takes a protocol line: {line}"
        );
    }
    assert!(
        stderr.contains("diag: deepseek-main"),
        "--verbose diagnostics go to stderr: {stderr}"
    );
}

#[test]
fn a_modern_era_exchange_answers_both_methods_as_complete() {
    let home = temp_home();
    write_list_config(home.path());
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let discovered = session.request("server/discover", json!({"_meta": meta}));
    assert_eq!(discovered["resultType"], "complete", "{discovered}");

    let listed = session.request("tools/list", json!({"_meta": meta}));
    assert_eq!(listed["resultType"], "complete", "{listed}");
    assert_eq!(listed["tools"].as_array().map(Vec::len), Some(3));
    assert_eq!(listed["ttlMs"], 0);
    assert_eq!(listed["cacheScope"], "public");

    let (status, _, stderr) = session.close();
    assert!(status.success(), "stderr: {stderr}");
}

#[test]
fn an_unknown_tool_is_invalid_params_and_closing_stdin_exits_zero() {
    let home = temp_home();
    write_list_config(home.path());

    let mut session = McpSession::start(home.path(), &["mcp"]);
    let answer = session.exchange(
        "tools/call",
        json!({"name": "no_such_tool", "arguments": {}}),
    );

    assert_eq!(answer["error"]["code"], -32602, "{answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no_such_tool")),
        "{answer}"
    );

    let (status, _, stderr) = session.close();
    assert_eq!(
        status.code(),
        Some(0),
        "a host closing stdin is an orderly exit: {stderr}"
    );
}
