/**
 * Typed access to the `quorgi` CLI: spawn it, parse its JSON, hand back the envelope.
 *
 * This wrapper owns no policy. Freshness, backoff, locking and precondition checks all
 * live in the CLI; the only decisions made here are how to start the process and how
 * to turn a broken answer into a typed error.
 */

import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";

/** An ISO-8601 UTC timestamp, as the CLI prints it. */
export type Timestamp = string;

/** The outcome of the last refresh of one account. */
export type Status =
  | "ok"
  | "unauthenticated"
  | "rate_limited"
  | "unavailable"
  | "misconfigured"
  | "held";

/** A window either refills periodically or is granted once. */
export type WindowKind = "recurring" | "allowance";

/** What a window's period is measured against. */
export type Anchor = "rolling" | "calendar" | "anniversary";

/** A string names a countable unit; `{ usd }` carries the currency code. */
export type Unit = "tokens" | "credits" | "requests" | "searches" | "unknown" | { usd: string };

/** A quantity and the unit it is measured in. */
export interface Amount {
  /** The measured quantity. */
  value: number;
  /** What the quantity counts. */
  unit: Unit;
}

/** Prepaid money or credits an account holds; the same shape as an amount. */
export type Balance = Amount;

/** One limit or allowance an account reports. */
export interface Window {
  /** Stable key: the provider's own, else derived from `duration_secs`. */
  id: string;
  /** Display name, possibly shortened by the adapter. */
  name: string;
  /** The window the adapter designates to represent the account. */
  primary: boolean;
  /** Recurring or allowance. */
  kind: WindowKind;
  /** Period length in seconds, when the provider states one. */
  duration_secs: number | null;
  /** What the period is measured against, when known. */
  anchor: Anchor | null;
  /** Start of an allowance, when stated. */
  starts_at: Timestamp | null;
  /** Where a recurring window resets. */
  resets_at: Timestamp | null;
  /** Where an allowance expires. */
  expires_at: Timestamp | null;
  /** Consumed amount. */
  used: Amount | null;
  /** Total amount. */
  limit: Amount | null;
  /** Amount left, as stated by the provider. */
  remaining: Amount | null;
  /** Consumed share, 0–100. */
  used_percent: number | null;
  /** Remaining share, 0–100. */
  remaining_percent: number | null;
}

/** One reset card: when it expires and the provider's own status word. */
export interface ResetCard {
  /** Absent means the card never expires. */
  expires_at: Timestamp | null;
  /** The provider's status string, unnormalised. */
  status: string;
}

/** The reset cards an account holds; the count is known even when the cards are not. */
export interface ResetCards {
  /** How many cards the account holds. */
  count: number;
  /** `null` when the detail request failed, an empty list when there are none. */
  cards: ResetCard[] | null;
}

/** Why a snapshot is not `ok`. */
export interface ErrorInfo {
  /** Human-readable reason. */
  message: string;
}

/** The stored answer for one account at one moment. */
export interface AccountSnapshot {
  /** Account id, as declared in the config. */
  account: string;
  /** Provider id, such as `codex`. */
  provider: string;
  /** Outcome of the last refresh. */
  status: Status;
  /** Plan name, when the provider states one. */
  plan: string | null;
  /** The provider saying spending is uncapped. */
  unlimited: boolean;
  /** Every window the account reports. */
  windows: Window[];
  /** Prepaid balances, in the units the provider stated. */
  balances: Balance[];
  /** Reset cards the account holds, when the provider reports them. */
  reset_cards: ResetCards | null;
  /** When the numbers were actually read. */
  observed_at: Timestamp | null;
  /** The provider's own observation time, when it sends one. */
  source_time: Timestamp | null;
  /** Age of the snapshot in seconds, derived at print time. */
  age_secs: number | null;
  /** Whether the snapshot is older than the account's TTL. */
  stale: boolean;
  /** Why the snapshot is not `ok`. */
  error: ErrorInfo | null;
}

/** The `quorgi get --json` envelope. */
export interface UsageEnvelope {
  /** Envelope version; this wrapper reads {@link USAGE_SCHEMA_VERSION}. */
  schema_version: 4;
  /** One snapshot per account, in declaration order. */
  accounts: AccountSnapshot[];
}

/** Where an account's secret comes from. */
export type CredentialKind = "env" | "secret" | "file" | "keychain" | "managed" | "none";

/** One account as declared in `config.toml`, flattened to what a list shows. */
export interface DeclaredAccount {
  /** Account id. */
  id: string;
  /** Display name: the label the config declares, else the id. */
  label: string;
  /** Provider id. */
  provider: string;
  /** Whether refreshes include this account. */
  enabled: boolean;
  /** The credential as a place to look, never its value. */
  credential: {
    /** Where the secret lives. */
    kind: CredentialKind;
    /** Variable name, secret key, file path or keychain name; `null` for `none`. */
    source: string | null;
  };
  /** The option keys the account sets, in config order. */
  options: string[];
}

/** The `quorgi accounts list --json` envelope. */
export interface AccountsEnvelope {
  /** Envelope version; this wrapper reads {@link ACCOUNTS_SCHEMA_VERSION}. */
  schema_version: 1;
  /** One row per declared account, in declaration order. */
  accounts: DeclaredAccount[];
}

/** Options shared by every call. */
export interface RunOptions {
  /** Path to the quorgi binary. Default: process.env.QUORGI_BIN, else "quorgi" resolved on PATH. */
  bin?: string;
  /** Environment for the child, merged over process.env (e.g. { QUORGI_HOME: "/tmp/x" }). */
  env?: NodeJS.ProcessEnv;
  /** Cancels the child; the promise rejects with QuorgiAbortedError. */
  signal?: AbortSignal;
  /** Milliseconds to wait before the child is killed. No default: the CLI bounds its own waits. */
  timeoutMs?: number;
}

/** Options for {@link getUsage}. */
export interface GetUsageOptions extends RunOptions {
  /** One account id: `quorgi get <account> --json`. */
  account?: string;
  /** `--cached-only`: read stored snapshots only, no network request, nothing written. */
  cachedOnly?: boolean;
}

/**
 * The `schema_version` of the usage envelope: the only one this wrapper reads.
 * Any other number rejects with {@link QuorgiSchemaError}.
 */
export const USAGE_SCHEMA_VERSION = 4;
/** The `schema_version` of the account list: the only one this wrapper reads. */
export const ACCOUNTS_SCHEMA_VERSION = 1;

/** Account keys in the usage envelope, in ABI order (crates/core/tests/abi.rs). */
export const ACCOUNT_KEYS = [
  "account",
  "provider",
  "status",
  "plan",
  "unlimited",
  "windows",
  "balances",
  "reset_cards",
  "observed_at",
  "source_time",
  "age_secs",
  "stale",
  "error",
] as const;

/** Window keys, in ABI order. */
export const WINDOW_KEYS = [
  "id",
  "name",
  "primary",
  "kind",
  "duration_secs",
  "anchor",
  "starts_at",
  "resets_at",
  "expires_at",
  "used",
  "limit",
  "remaining",
  "used_percent",
  "remaining_percent",
] as const;

/** Keys of one declared account in the `accounts list` envelope. */
export const DECLARED_ACCOUNT_KEYS = [
  "id",
  "label",
  "provider",
  "enabled",
  "credential",
  "options",
] as const;

/** `true` only when A and B have exactly the same keys. */
type SameKeys<A, B> = [Exclude<keyof A, keyof B>] extends [never]
  ? [Exclude<keyof B, keyof A>] extends [never]
    ? true
    : never
  : never;

const accountKeysMatchAbi: SameKeys<
  AccountSnapshot,
  Record<(typeof ACCOUNT_KEYS)[number], unknown>
> = true;
const windowKeysMatchAbi: SameKeys<Window, Record<(typeof WINDOW_KEYS)[number], unknown>> = true;
const declaredAccountKeysMatchAbi: SameKeys<
  DeclaredAccount,
  Record<(typeof DECLARED_ACCOUNT_KEYS)[number], unknown>
> = true;

void accountKeysMatchAbi;
void windowKeysMatchAbi;
void declaredAccountKeysMatchAbi;

/** The stable discriminator carried by every {@link QuorgiError}. */
export type QuorgiErrorCode = "spawn" | "failed" | "malformed" | "schema" | "timeout" | "aborted";

/** Base class for every failure this wrapper reports. */
export abstract class QuorgiError extends Error {
  /** Which kind of failure this is. */
  abstract readonly code: QuorgiErrorCode;
}

/** The binary could not be started (ENOENT, EACCES, ...). */
export class QuorgiSpawnError extends QuorgiError {
  readonly code = "spawn" as const;
  /** The path that was tried. */
  readonly bin: string;

  constructor(bin: string, cause: unknown) {
    super(spawnMessage(bin, cause), { cause });
    this.name = "QuorgiSpawnError";
    this.bin = bin;
  }
}

/** The CLI exited non-zero, or was killed by a signal this wrapper did not send. */
export class QuorgiFailedError extends QuorgiError {
  readonly code = "failed" as const;
  /** The command that failed. */
  readonly command: Command;
  /** Exit code, or `null` when a signal ended the process. */
  readonly exitCode: number | null;
  /** The signal that ended the process, if one did. */
  readonly signal: NodeJS.Signals | null;
  /** Everything the CLI wrote to stderr. */
  readonly stderr: string;
  /** Everything the CLI wrote to stdout. */
  readonly stdout: string;

  constructor(
    command: Command,
    exitCode: number | null,
    signal: NodeJS.Signals | null,
    stderr: string,
    stdout: string,
  ) {
    super(failureMessage(command, exitCode, signal, stderr));
    this.name = "QuorgiFailedError";
    this.command = command;
    this.exitCode = exitCode;
    this.signal = signal;
    this.stderr = stderr;
    this.stdout = stdout;
  }
}

/** The CLI exited 0 but stdout is not a JSON object with an `accounts` array. */
export class QuorgiMalformedError extends QuorgiError {
  readonly code = "malformed" as const;
  /** The command whose output could not be read. */
  readonly command: Command;
  /** The raw stdout that was rejected. */
  readonly stdout: string;

  constructor(command: Command, stdout: string, cause: unknown) {
    super(`quorgi ${command} printed output that is not a JSON object with an "accounts" array`, {
      cause,
    });
    this.name = "QuorgiMalformedError";
    this.command = command;
    this.stdout = stdout;
  }
}

/** The envelope version is not the one this wrapper reads. */
export class QuorgiSchemaError extends QuorgiError {
  readonly code = "schema" as const;
  /** The command whose envelope had the wrong version. */
  readonly command: Command;
  /** The version this wrapper reads. */
  readonly expected: number;
  /** The version the CLI printed. */
  readonly received: number;

  constructor(command: Command, expected: number, received: number) {
    super(schemaMessage(command, expected, received));
    this.name = "QuorgiSchemaError";
    this.command = command;
    this.expected = expected;
    this.received = received;
  }
}

/** `timeoutMs` elapsed and the child was killed. */
export class QuorgiTimeoutError extends QuorgiError {
  readonly code = "timeout" as const;
  /** The command that did not finish. */
  readonly command: Command;
  /** The limit that elapsed. */
  readonly timeoutMs: number;

  constructor(command: Command, timeoutMs: number) {
    super(`quorgi ${command} did not finish within ${timeoutMs} ms`);
    this.name = "QuorgiTimeoutError";
    this.command = command;
    this.timeoutMs = timeoutMs;
  }
}

/** The caller's {@link RunOptions.signal} aborted the call. */
export class QuorgiAbortedError extends QuorgiError {
  readonly code = "aborted" as const;
  /** The command that was aborted. */
  readonly command: Command;

  constructor(command: Command, cause: unknown) {
    super(`quorgi ${command} was aborted`, { cause });
    this.name = "QuorgiAbortedError";
    this.command = command;
  }
}

/** Asks the CLI for a usage snapshot. */
export function getUsage(options?: GetUsageOptions): Promise<UsageEnvelope> {
  const args = [
    "get",
    ...(options?.account ? [options.account] : []),
    ...(options?.cachedOnly ? ["--cached-only"] : []),
    "--json",
  ];
  return run<UsageEnvelope>("get", args, USAGE_SCHEMA_VERSION, options);
}

/** Asks the CLI which accounts the config declares. */
export function listAccounts(options?: RunOptions): Promise<AccountsEnvelope> {
  return run<AccountsEnvelope>(
    "accounts list",
    ["accounts", "list", "--json"],
    ACCOUNTS_SCHEMA_VERSION,
    options,
  );
}

/** The command name carried by errors: the only two the wrapper runs. */
type Command = "get" | "accounts list";

function spawnMessage(bin: string, cause: unknown): string {
  const detail = cause instanceof Error ? cause.message : String(cause);
  return `could not start quorgi at ${JSON.stringify(bin)}: ${detail}. Set the \`bin\` option, set QUORGI_BIN, or install quorgi on PATH.`;
}

/** The CLI's first line says why. A message without it makes a person open `stderr` to learn the obvious. */
function failureMessage(
  command: Command,
  exitCode: number | null,
  signal: NodeJS.Signals | null,
  stderr: string,
): string {
  const what =
    exitCode === null
      ? `quorgi ${command} was killed by ${signal ?? "a signal"}`
      : `quorgi ${command} exited with code ${exitCode}`;
  const reason = stderr.split("\n")[0]?.trim();
  return reason ? `${what}: ${reason}` : what;
}

function schemaMessage(command: Command, expected: number, received: number): string {
  if (!Number.isFinite(received)) {
    return `quorgi ${command} printed no numeric schema_version; this wrapper reads schema_version ${expected}. Upgrade quorgi.`;
  }
  if (received < expected) {
    return `quorgi ${command} printed schema_version ${received}, but this wrapper reads ${expected}: the installed quorgi is older than this wrapper. Upgrade quorgi.`;
  }
  return `quorgi ${command} printed schema_version ${received}, but this wrapper reads ${expected}: this wrapper is older than quorgi. Upgrade the quorgi npm package.`;
}

/** SIGTERM first; a child that ignores it is killed this much later. */
const ESCALATION_MS = 1000;

function run<T>(
  command: Command,
  args: string[],
  expectedSchema: number,
  options: RunOptions | undefined,
): Promise<T> {
  const timeoutMs = options?.timeoutMs;
  if (timeoutMs !== undefined && !(Number.isFinite(timeoutMs) && timeoutMs > 0)) {
    return Promise.reject(
      new TypeError(`timeoutMs must be a finite number greater than 0, received ${String(timeoutMs)}`),
    );
  }

  const signal = options?.signal;
  if (signal?.aborted) {
    return Promise.reject(new QuorgiAbortedError(command, signal.reason ?? signal));
  }

  const bin = options?.bin || process.env.QUORGI_BIN || "quorgi";
  const env = { ...process.env, ...options?.env };

  return new Promise<T>((resolve, reject) => {
    let child: ChildProcess;
    try {
      child = spawn(bin, args, {
        env,
        stdio: ["ignore", "pipe", "pipe"],
        windowsHide: true,
      });
    } catch (cause) {
      reject(new QuorgiSpawnError(bin, cause));
      return;
    }

    let stdout = "";
    let stderr = "";
    let settled = false;
    let spawned = false;
    let aborted = false;
    let abortCause: unknown = "aborted";
    let firedTimeoutMs: number | null = null;
    let deadline: NodeJS.Timeout | undefined;
    let escalation: NodeJS.Timeout | undefined;

    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => {
      stdout += chunk;
    });
    child.stderr?.setEncoding("utf8");
    child.stderr?.on("data", (chunk: string) => {
      stderr += chunk;
    });

    const settle = (action: () => void) => {
      if (settled) return;
      settled = true;
      if (deadline !== undefined) clearTimeout(deadline);
      action();
    };

    /**
     * Ends the child. The escalation is cleared when the process is gone, not when the
     * promise settles: a call that has rejected must not leave a process behind.
     */
    const stop = () => {
      child.kill("SIGTERM");
      escalation = setTimeout(() => {
        if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
      }, ESCALATION_MS);
      escalation.unref();
    };

    // The signal is handled here rather than handed to `spawn`, so that an abort and a
    // timeout end the same way: the child dies first, then the promise rejects.
    const onAbort = () => {
      aborted = true;
      abortCause = signal?.reason ?? "aborted";
      stop();
    };
    signal?.addEventListener("abort", onAbort, { once: true });

    child.on("spawn", () => {
      spawned = true;
    });

    // Before `spawn` fires, an error means the binary could not be started. After it,
    // the process is running, and `close` is the one event that ends the call.
    child.on("error", (error: Error) => {
      if (!spawned) settle(() => reject(new QuorgiSpawnError(bin, error)));
    });

    if (timeoutMs !== undefined) {
      deadline = setTimeout(() => {
        firedTimeoutMs = timeoutMs;
        stop();
      }, timeoutMs);
    }

    child.on("close", (code, closeSignal) => {
      signal?.removeEventListener("abort", onAbort);
      if (escalation !== undefined) clearTimeout(escalation);
      settle(() => {
        if (aborted) {
          reject(new QuorgiAbortedError(command, abortCause));
          return;
        }
        if (firedTimeoutMs !== null) {
          reject(new QuorgiTimeoutError(command, firedTimeoutMs));
          return;
        }
        if (code !== 0) {
          reject(new QuorgiFailedError(command, code, closeSignal, stderr, stdout));
          return;
        }
        try {
          resolve(parseEnvelope<T>(command, expectedSchema, stdout));
        } catch (error) {
          reject(error);
        }
      });
    });
  });
}

function parseEnvelope<T>(
  command: Command,
  expectedSchema: number,
  stdout: string,
): T {
  let value: unknown;
  try {
    value = JSON.parse(stdout);
  } catch (cause) {
    throw new QuorgiMalformedError(command, stdout, cause);
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new QuorgiMalformedError(command, stdout, new TypeError("the envelope is not an object"));
  }
  const record = value as Record<string, unknown>;
  if (!Array.isArray(record.accounts)) {
    throw new QuorgiMalformedError(
      command,
      stdout,
      new TypeError(`the envelope has no "accounts" array`),
    );
  }
  const rawVersion = record.schema_version;
  const received = typeof rawVersion === "number" ? rawVersion : Number.NaN;
  if (received !== expectedSchema) {
    throw new QuorgiSchemaError(command, expectedSchema, received);
  }
  return record as T;
}
