# Security policy

## Credential and privacy design

- **Read-only external credentials.** quorgi reads credentials from files, environment variables, `secrets.toml`, or the OS keychain without editing or rotating them. Only `quorgi auth login` writes a managed credential file under `<config dir>/credentials/`.
- **Local file permissions.** quorgi creates its data directories with mode `0700` on Unix and stores managed credential files readable only by their owner. `quorgi doctor` warns if `secrets.toml` is readable by other users instead of mode `0600`.
- **Output redaction.** Before errors, `--verbose` logs, `--json` envelopes, or MCP responses leave the process, `quorgi_core::redact` masks known secrets along with Bearer tokens, JWTs, cookies, API keys, and email addresses.
- **Network guard.** Configure `[precondition.public_ip]` in `config.toml` to block provider requests when the machine is not on an expected public IP address.

## Reporting a vulnerability

Do not report security vulnerabilities in public GitHub issues.

Report vulnerabilities privately through GitHub Security Advisories for [imyelo/quorgi](https://github.com/imyelo/quorgi/security/advisories/new). Include steps to reproduce the issue, affected versions, and any sanitized sample input or output.
