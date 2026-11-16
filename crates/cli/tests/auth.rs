//! `quorgi auth` as a process sees it, without reaching a real auth service.
//!
//! The login flow's HTTP behaviour is covered by the provider's replay tests; these
//! cases pin the command's admission rules and exit codes: a missing config, a missing
//! account, a credential kind that is not managed, and a keychain account that needs
//! no quorgi login.

mod support;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;

use support::{Output, run, run_env, temp_home};

fn write_config(home: &Path, text: &str) {
    fs::write(home.join("config.toml"), text).expect("write config");
}

fn assert_code(output: &Output, expected: i32) {
    assert_eq!(
        output.code, expected,
        "stdout: {}\nstderr: {}",
        output.stdout, output.stderr
    );
}

#[test]
fn a_missing_config_is_a_hard_error() {
    let home = temp_home();

    let output = run(home.path(), &["auth", "login", "qianwen-personal"]);

    assert_code(&output, 2);
    assert!(output.stderr.contains("no config"), "{}", output.stderr);
}

#[test]
fn a_secret_account_is_refused_with_the_kind_it_uses() {
    let home = temp_home();
    write_config(
        home.path(),
        r#"
[[accounts]]
id = "qianwen-personal"
provider = "qianwen"
credential = { kind = "secret", name = "qianwen" }
"#,
    );

    let output = run(home.path(), &["auth", "login", "qianwen-personal"]);

    assert_code(&output, 2);
    assert!(
        output.stderr.contains("uses credential kind \"secret\""),
        "{}",
        output.stderr
    );
}

#[test]
fn a_keychain_account_needs_no_quorgi_login() {
    let home = temp_home();
    write_config(
        home.path(),
        r#"
[[accounts]]
id = "qianwen-personal"
provider = "qianwen"
credential = { kind = "keychain", name = "qianwen-cli/cli_credentials" }
"#,
    );

    let output = run(home.path(), &["auth", "login", "qianwen-personal"]);

    assert_code(&output, 0);
    assert!(
        output.stdout.contains("no quorgi login is needed"),
        "{}",
        output.stdout
    );
}

#[test]
fn accounts_add_accepts_a_managed_credential() {
    let home = temp_home();

    let output = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "qianwen-personal",
            "--provider",
            "qianwen",
            "--credential-kind",
            "managed",
            "--credential-name",
            "qianwen-personal",
        ],
    );

    assert_code(&output, 0);
    let config = fs::read_to_string(home.path().join("config.toml")).expect("config");
    assert!(config.contains("kind = \"managed\""), "{config}");
    assert!(config.contains("name = \"qianwen-personal\""), "{config}");
    assert!(
        output.stdout.contains("quorgi auth login qianwen-personal"),
        "{}",
        output.stdout
    );
}

/// A loopback auth service that answers the code request, then the poll.
fn auth_stub(bodies: Vec<&'static str>) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local address").port();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for body in bodies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut request = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                request.push_str(&line);
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            requests.push(request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
        requests
    });

    (format!("http://127.0.0.1:{port}"), handle)
}

#[test]
fn a_managed_login_writes_a_0600_credential_and_prints_no_token() {
    let home = temp_home();
    write_config(
        home.path(),
        r#"
[[accounts]]
id = "qianwen-personal"
provider = "qianwen"
credential = { kind = "managed", name = "qianwen-personal" }
"#,
    );
    let (base, server) = auth_stub(vec![
        r#"{"Data":{"Token":"device-code","ExpiresIn":300,"VerificationUrl":"https://account.qianwenai.com/sso?auth_token=secret","Interval":1},"Success":true}"#,
        r#"{"Data":{"Status":"complete","Credentials":{"AccessToken":"access-token","ExpireTime":"2026-12-01T00:00:00Z","User":{"AliyunId":"user-1"}}},"Success":true}"#,
    ]);

    let output = run_env(
        home.path(),
        &["auth", "login", "qianwen-personal"],
        &[("QUORGI_QIANWEN_AUTH_URL", base.as_str())],
    );

    assert_code(&output, 0);
    assert!(
        output.stdout.contains("authorized as user-1"),
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains("2026-12-01T00:00:00Z"),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("access-token"),
        "the token is never printed"
    );
    assert!(
        !output.stderr.contains("access-token"),
        "the token is never printed"
    );

    let path = home
        .path()
        .join("credentials")
        .join("qianwen-personal.json");
    let stored = fs::read_to_string(&path).expect("the managed credential");
    assert!(
        stored.contains("\"access_token\": \"access-token\""),
        "{stored}"
    );
    assert!(stored.contains("2026-12-01T00:00:00Z"), "{stored}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let requests = server.join().expect("the stub");
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].contains("code_challenge_method=S256"),
        "{}",
        requests[0]
    );
    assert!(requests[1].contains("token=device-code"), "{}", requests[1]);
}

#[cfg(target_os = "macos")]
#[test]
fn a_keychain_credential_is_read_through_the_security_command() {
    use std::os::unix::fs::PermissionsExt;

    let home = temp_home();
    let bin = home.path().join("bin");
    fs::create_dir_all(&bin).expect("bin");
    let security = bin.join("security");
    fs::write(
        &security,
        "#!/bin/sh\nprintf '%s' '{\"access_token\":\"keychain-token\",\"expires_at\":\"2026-12-01T00:00:00Z\",\"user\":{\"aliyunId\":\"user-1\"}}'\n",
    )
    .expect("fake security");
    fs::set_permissions(&security, fs::Permissions::from_mode(0o755)).expect("executable");

    write_config(
        home.path(),
        r#"
[[accounts]]
id = "qianwen-personal"
provider = "qianwen"
credential = { kind = "keychain", name = "qianwen-cli/cli_credentials" }
"#,
    );

    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = run_env(home.path(), &["doctor"], &[("PATH", path.as_str())]);

    assert!(
        output
            .stdout
            .contains("kind = keychain, entry qianwen-cli/cli_credentials"),
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("readable"), "{}", output.stdout);
    assert!(
        !output.stdout.contains("keychain-token") && !output.stderr.contains("keychain-token"),
        "the token is never printed"
    );
}
