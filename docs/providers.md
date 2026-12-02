# Provider reference

This build registers 10 provider adapters in registry order.

## Summary

| Id | Data read | Default `min_interval_secs` | Default `ttl_secs` | Discovery |
| --- | --- | --- | --- | --- |
| `codex` | 5-hour and weekly windows, plan, credits, reset cards | `60` | `300` | Yes |
| `zai` | 5-hour and weekly windows, reset cards, balance | `60` | `300` | No |
| `opencode-go` | Rolling, weekly, and monthly windows | `60` | `300` | No |
| `minimax` | Per-model interval and weekly windows | `60` | `300` | No |
| `newapi` | Account balance or token quota allowance | `600` | `1800` | No |
| `magpie` | Single upstream quota from a local magpie service | `120` | `300` | Yes |
| `qianwen` | Token plan windows and pay-as-you-go balance | `60` | `300` | Yes |
| `deepseek` | Prepaid balance per currency | `300` | `1800` | No |
| `pen` | Plan name and period allowances | `300` | `1800` | Yes |
| `antigravity` | Gemini and third-party family windows, plan name | `300` | `1800` | Yes |

Every provider accepts `options.base_url` to point at a relay, mirror, or test server. If `base_url` already ends with the provider endpoint path, quorgi does not append the path a second time.

## `codex`

Reads Codex CLI plan usage, credit balance, and reset cards from ChatGPT backend endpoints (`/wham/usage`, or `/api/codex/usage` on relays).

- **Credential.** Use `file` pointing to Codex CLI's `auth.json`.
- **Options.** Accepts `base_url` (default `https://chatgpt.com/backend-api`).
- **Discovery.** Checks `$CODEX_HOME/auth.json` and `~/.codex/auth.json`, deduplicating canonical paths.

## `zai`

Reads Z.ai GLM coding plan quota windows, reset cards, and customer balance.

- **Credential.** Supply an API key via `env`, `secret`, or `file`. quorgi sends it as the raw `Authorization` header without `Bearer`.
- **Options.** Accepts `base_url` (default `https://api.z.ai`). Set `base_url = "https://open.bigmodel.cn"` for mainland accounts billed in CNY. Other hosts report USD.
- **Discovery.** None.

## `opencode-go`

Reads OpenCode Go subscription rolling, weekly, and monthly windows from `/v1/usage`.

- **Credential.** Supply a bearer token via `env`, `secret`, or `file`.
- **Options.** Accepts `base_url` (default `https://opencode.ai/zen/go`).
- **Discovery.** None.

## `minimax`

Reads MiniMax token plan interval and weekly windows per model from `/v1/token_plan/remains`.

- **Credential.** Supply an API key via `env`, `secret`, or `file`.
- **Options.** Accepts `base_url`. Without `base_url`, quorgi tries `https://api.minimax.io` first and falls back once to `https://api.minimaxi.com`. Setting `base_url` disables fallback.
- **Discovery.** None.

## `newapi`

Reads balance or token quota from a self-hosted NewAPI (`QuantumNous/new-api`) site.

- **Credential.** Supply an account access token for `mode = "account"` or an `sk-` API key for `mode = "token"`.
- **Options.**
	- `base_url` (required) sets the base URL of your NewAPI site.
	- `mode` (required) must be `"account"` to query `/api/user/self`, or `"token"` to query `/api/usage/token/`.
	- `user_id` (optional) sends the `New-Api-User` header in `account` mode.
- **Discovery.** None.

## `magpie`

Reads one upstream entry from a running local [magpie](https://github.com/yetone/magpie) aggregator.

- **Credential.** Use `none`. quorgi sends no `Authorization` header.
- **Options.**
	- `base_url` (default `http://127.0.0.1:3425`) sets the magpie service URL.
	- `upstream` (required) selects one `<provider>/<kind>` upstream returned by `/v1/magpie/quotas`.
- **Discovery.** Queries `$QUORGI_MAGPIE_URL` (or `http://127.0.0.1:3425`) and lists one candidate per upstream.

## `qianwen`

Reads Alibaba Qianwen Token Plan windows and pay-as-you-go balance through the CLI console API.

- **Credential.** Use `keychain` (`qianwen-cli/cli_credentials`), `file` (plaintext token file), or `managed` (obtained via `quorgi auth login <account>`). An `sk-sp-` model API key cannot read console quotas.
- **Options.** Accepts `base_url` (default `https://cli.qianwenai.com`).
- **Discovery.** Reports a `keychain` candidate when `~/.qianwen` exists on macOS or Linux. On other platforms, use `managed` credentials with `quorgi auth login`.

## `deepseek`

Reads DeepSeek prepaid balance per currency from `/user/balance`. DeepSeek reports no quota windows.

- **Credential.** Supply a bearer API key via `env`, `secret`, or `file`.
- **Options.** Accepts `base_url` (default `https://api.deepseek.com`).
- **Discovery.** None.

## `pen`

Reads pen.dev plan name and period allowances (agent days, image generations, and hosted-model credit).

- **Credential.** Use `file` pointing to `~/.pencil/session-desktop.json` or `~/.pencil/session-cli.json`.
- **Options.** Accepts `base_url` (default `https://api.pen.dev`).
- **Discovery.** Checks `~/.pencil/session-desktop.json` and `~/.pencil/session-cli.json`.

## `antigravity`

Reads Google Antigravity (`agy` CLI) 5-hour and weekly quota windows for Gemini and third-party model families, plus the plan tier name.

Two modes, chosen by `options.mode`. Nothing is inferred from the credential.

- **CLI mode** (default, `options.mode = "cli"`). Runs `agy -p /quota --output-format json` and reads its answer. The CLI owns its login and refreshes its own token, so no credential is needed and quorgi sends nothing to Google. Takes 12–25 seconds per refresh, because the CLI starts a language server first.
  - **Options.** `binary` names the program (default `agy`, found on `PATH`).
  - **Credential.** Usually `none`. A token, when the account names one, only buys the plan label.
- **API mode** (`options.mode = "api"`). Asks the AI Code service directly with the CLI's stored OAuth token.
  - **Credential.** `keychain` with name `gemini/antigravity`.
  - **Options.** Accepts `base_url` (default `https://daily-cloudcode-pa.googleapis.com`).
  - **Caveat.** The service answers only a client that names itself the CLI, so a request carrying quorgi's own `User-Agent` is refused with `403` and a licence message. quorgi does not borrow the vendor's name: this mode answers only once the vendor licenses a third-party client. `.scratch/antigravity-provider/issues/01-ask-agy-for-a-license.md` records that request, and CLI mode is the mode that works today.
- **Discovery.** Reports one `none` candidate, already in CLI mode, when `~/.gemini/antigravity-cli` exists.
- **Validation.** `options.mode` is the switch and nothing infers it from the credential (the same rule `newapi` follows). `settings apply` refuses a spelling that is neither `cli` nor `api`, and `doctor` reports the mode as `account.antigravity_mode`, including an `api` account that names no credential.
