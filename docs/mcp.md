# MCP server guide

`quorgi mcp` runs an MCP server over stdio. It supports protocol revisions up to `2025-11-25` (with `initialize`) and `2026-07-28` (per-request protocol version in `_meta`).

## Test the server locally

Send JSON-RPC requests to stdin to list tools or query usage:

```bash
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | quorgi mcp
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_usage"}}' | quorgi mcp
```

Each line prints one JSON-RPC response on stdout. The server reads configuration on every call, shares snapshots and coordination locks with the CLI, and exits with status `0` when stdin closes. Pass `--verbose` to write diagnostics to stderr without polluting stdout.

## Add quorgi to a host

Use the absolute binary path printed by `command -v quorgi` because MCP hosts often start with a minimal `PATH`.

### CLI registration

Run the command for your host:

```bash
# Claude Code
claude mcp add quorgi -- "$(command -v quorgi)" mcp

# Codex
codex mcp add quorgi -- "$(command -v quorgi)" mcp

# OpenCode (add --global to write user config instead of project config)
opencode mcp add quorgi -- "$(command -v quorgi)" mcp
```

### JSON configuration

For hosts that read an `mcpServers` JSON file, such as `.mcp.json` or `~/.cursor/mcp.json`, add this entry:

```json
{
	"mcpServers": {
		"quorgi": {
			"type": "stdio",
			"command": "/absolute/path/to/quorgi",
			"args": ["mcp"]
		}
	}
}
```

### Forward `QUORGI_HOME`

If your configuration lives outside the default XDG directory, pass `QUORGI_HOME` explicitly so the host environment provides it:

```bash
claude mcp add quorgi -e QUORGI_HOME=/path/to/home -- "$(command -v quorgi)" mcp
codex mcp add --env QUORGI_HOME=/path/to/home quorgi -- "$(command -v quorgi)" mcp
opencode mcp add quorgi --env QUORGI_HOME=/path/to/home -- "$(command -v quorgi)" mcp
```

In a JSON config file, add `"env": { "QUORGI_HOME": "/path/to/home" }` inside the `quorgi` server object.

## Tools reference

| Tool | Arguments | Equivalent CLI command |
| --- | --- | --- |
| `list_accounts` | none | `quorgi accounts list --json` |
| `get_usage` | `account` (optional id) | `quorgi get [<account>] --json` |
| `refresh_usage` | `account` (optional id) | `quorgi refresh [<account>] --json` |

Every tool reads `config.toml` fresh on each call, so config edits take effect without restarting the server.

`get_usage` and `refresh_usage` return the JSON envelope in `structuredContent` and as JSON text in the first `content` item.

## Troubleshooting

| Symptom | Cause | Action |
| --- | --- | --- |
| Host fails to start server | `command` is not an absolute path or is missing | Replace `command` with the output of `command -v quorgi`. |
| `refresh_usage` returns `isError: true` with `unauthenticated` | Account credential expired | Sign in again in the tool that owns the credential, or run `quorgi auth login <account>` for a managed credential. |
| `refresh_usage` returns `isError: true` with `held` | `[precondition.public_ip]` did not match | Connect from an expected network or update `expect` in `config.toml`. |
| `Unknown tool` or `unknown argument` | Caller passed an unsupported name | Call `tools/list` to inspect the supported tool names and the optional `account` parameter. |

`get_usage` leaves account errors inside the envelope without setting `isError: true`. Only `refresh_usage` sets `isError: true` when an account fails or is held.
