// Every test here runs a fake `quorgi` built on the spot, so nothing touches the
// network, the real CLI, or the caller's config.

import assert from "node:assert/strict";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { test } from "node:test";
import type { TestContext } from "node:test";

import {
  getUsage,
  listAccounts,
  QuorgiAbortedError,
  QuorgiError,
  QuorgiFailedError,
  QuorgiMalformedError,
  QuorgiSchemaError,
  QuorgiSpawnError,
  QuorgiTimeoutError,
} from "../src/index.ts";

/** A self-contained fake binary: mode and payloads arrive through the environment. */
const FAKE = `#!/usr/bin/env node
const fs = require("node:fs");
const mode = process.env.FAKE_MODE ?? "echo";
const argv = process.argv.slice(2);
if (mode === "echo") {
  const schema_version = argv[0] === "accounts" ? 1 : 4;
  process.stdout.write(JSON.stringify({
    schema_version,
    accounts: [],
    argv,
    env: {
      QUORGI_HOME: process.env.QUORGI_HOME ?? null,
      FAKE_MARK: process.env.FAKE_MARK ?? null,
    },
  }));
} else if (mode === "print") {
  if (process.env.FAKE_STDOUT !== undefined) process.stdout.write(process.env.FAKE_STDOUT);
  if (process.env.FAKE_STDERR !== undefined) process.stderr.write(process.env.FAKE_STDERR);
  process.exit(Number(process.env.FAKE_EXIT ?? "0"));
} else if (mode === "hang") {
  if (process.env.FAKE_PIDFILE !== undefined) fs.writeFileSync(process.env.FAKE_PIDFILE, String(process.pid));
  if (process.env.FAKE_IGNORE_SIGTERM === "1") process.on("SIGTERM", () => {});
  setInterval(() => {}, 1000);
} else if (mode === "crash") {
  process.kill(process.pid, "SIGKILL");
}
`;

interface Fake {
  dir: string;
  bin: string;
}

/** Writes a fake `quorgi` into its own temp dir, removed when the test ends. */
async function fake(t: TestContext): Promise<Fake> {
  const dir = await mkdtemp(path.join(tmpdir(), "quorgi-fake-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bin = path.join(dir, "quorgi");
  await writeFile(bin, FAKE);
  await chmod(bin, 0o755);
  return { dir, bin };
}

interface Echo {
  schema_version: number;
  accounts: unknown[];
  argv: string[];
  env: { QUORGI_HOME: string | null; FAKE_MARK: string | null };
}

/** Runs a promise that must reject and returns the error, failing otherwise. */
async function rejection(promise: Promise<unknown>): Promise<unknown> {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("expected the call to reject");
}

/** Restores a process environment variable after the test, whatever it was. */
function env(t: TestContext, name: string, value: string | undefined): void {
  const previous = process.env[name];
  if (value === undefined) delete process.env[name];
  else process.env[name] = value;
  t.after(() => {
    if (previous === undefined) delete process.env[name];
    else process.env[name] = previous;
  });
}

const FULL_ENVELOPE = {
  schema_version: 4,
  accounts: [
    {
      account: "pen-one",
      provider: "pen",
      status: "ok",
      plan: "Sample",
      unlimited: false,
      windows: [
        {
          id: "image_generations",
          name: "images",
          primary: true,
          kind: "recurring",
          duration_secs: 2592000,
          anchor: null,
          starts_at: null,
          resets_at: "2027-01-31T00:00:00Z",
          expires_at: null,
          used: { value: 0, unit: "unknown" },
          limit: { value: 350, unit: "unknown" },
          remaining: { value: 350, unit: "unknown" },
          used_percent: 0,
          remaining_percent: 100,
        },
      ],
      balances: [{ value: 12.5, unit: "credits" }],
      reset_cards: { count: 1, cards: [{ expires_at: "2026-12-01T00:00:00Z", status: "available" }] },
      observed_at: "2026-11-24T00:00:00Z",
      source_time: null,
      age_secs: 5,
      stale: false,
      error: null,
    },
  ],
};

test("get asks for every account", async (t) => {
  const { bin } = await fake(t);
  const result = (await getUsage({ bin })) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "--json"]);
});

test("get asks for one account", async (t) => {
  const { bin } = await fake(t);
  const result = (await getUsage({ bin, account: "glm" })) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "glm", "--json"]);
});

test("get passes --cached-only after the account", async (t) => {
  const { bin } = await fake(t);
  const result = (await getUsage({ bin, account: "glm", cachedOnly: true })) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "glm", "--cached-only", "--json"]);
});

test("get passes --cached-only with no account", async (t) => {
  const { bin } = await fake(t);
  const result = (await getUsage({ bin, cachedOnly: true })) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "--cached-only", "--json"]);
});

test("accounts list asks for the list", async (t) => {
  const { bin } = await fake(t);
  const result = (await listAccounts({ bin })) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["accounts", "list", "--json"]);
});

test("the parent environment reaches the child", async (t) => {
  const { bin } = await fake(t);
  const home = path.join((await fake(t)).dir, "home");
  env(t, "QUORGI_HOME", home);
  const result = (await getUsage({ bin })) as unknown as Echo;
  assert.equal(result.env.QUORGI_HOME, home);
});

test("the env option overrides the parent environment", async (t) => {
  const { bin } = await fake(t);
  const override = path.join((await fake(t)).dir, "override");
  env(t, "QUORGI_HOME", "/somewhere/else");
  const result = (await getUsage({ bin, env: { QUORGI_HOME: override } })) as unknown as Echo;
  assert.equal(result.env.QUORGI_HOME, override);
});

test("the bin option wins over QUORGI_BIN", async (t) => {
  const { bin } = await fake(t);
  env(t, "QUORGI_BIN", path.join((await fake(t)).dir, "missing"));
  const result = (await getUsage({ bin })) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "--json"]);
});

test("QUORGI_BIN is the default binary", async (t) => {
  const { bin } = await fake(t);
  env(t, "QUORGI_BIN", bin);
  const result = (await getUsage()) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "--json"]);
});

test("quorgi on PATH is the fallback binary", async (t) => {
  const { bin } = await fake(t);
  env(t, "QUORGI_BIN", undefined);
  env(t, "PATH", `${path.dirname(bin)}${path.delimiter}${process.env.PATH ?? ""}`);
  const result = (await getUsage()) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "--json"]);
});

test("an empty QUORGI_BIN falls back to quorgi on PATH", async (t) => {
  const { bin } = await fake(t);
  env(t, "QUORGI_BIN", "");
  env(t, "PATH", `${path.dirname(bin)}${path.delimiter}${process.env.PATH ?? ""}`);
  const result = (await getUsage()) as unknown as Echo;
  assert.deepStrictEqual(result.argv, ["get", "--json"]);
});

test("a good envelope resolves to exactly what the CLI printed", async (t) => {
  const { bin } = await fake(t);
  const result = await getUsage({
    bin,
    env: { FAKE_MODE: "print", FAKE_STDOUT: JSON.stringify(FULL_ENVELOPE), FAKE_EXIT: "0" },
  });
  assert.deepStrictEqual(result, FULL_ENVELOPE);
});

test("a non-zero exit carries the code and both streams", async (t) => {
  const { bin } = await fake(t);
  const stderr = "error: invalid config\n  path: /tmp/config.toml\n  line: 1\n";
  const error = await rejection(
    getUsage({
      bin,
      env: { FAKE_MODE: "print", FAKE_STDOUT: "", FAKE_STDERR: stderr, FAKE_EXIT: "2" },
    }),
  );
  assert.ok(error instanceof QuorgiError);
  assert.ok(error instanceof QuorgiFailedError);
  assert.equal(error.name, "QuorgiFailedError");
  assert.equal(error.code, "failed");
  assert.equal(error.command, "get");
  assert.equal(error.exitCode, 2);
  assert.equal(error.signal, null);
  assert.equal(error.stderr, stderr);
  assert.equal(error.stdout, "");
  assert.equal(error.message, "quorgi get exited with code 2: error: invalid config");
});

test("death by signal is a failure with no exit code", async (t) => {
  const { bin } = await fake(t);
  const error = await rejection(
    listAccounts({ bin, env: { FAKE_MODE: "crash" } }),
  );
  assert.ok(error instanceof QuorgiFailedError);
  assert.equal(error.command, "accounts list");
  assert.equal(error.exitCode, null);
  assert.equal(error.signal, "SIGKILL");
});

test("stdout that is not JSON is malformed", async (t) => {
  const { bin } = await fake(t);
  const error = await rejection(
    getUsage({ bin, env: { FAKE_MODE: "print", FAKE_STDOUT: "not json at all", FAKE_EXIT: "0" } }),
  );
  assert.ok(error instanceof QuorgiError);
  assert.ok(error instanceof QuorgiMalformedError);
  assert.equal(error.name, "QuorgiMalformedError");
  assert.equal(error.code, "malformed");
  assert.equal(error.stdout, "not json at all");
});

test("stdout that is not an object is malformed", async (t) => {
  const { bin } = await fake(t);
  const error = await rejection(
    getUsage({ bin, env: { FAKE_MODE: "print", FAKE_STDOUT: "[]", FAKE_EXIT: "0" } }),
  );
  assert.ok(error instanceof QuorgiMalformedError);
  assert.equal(error.stdout, "[]");
});

test("an envelope without an accounts array is malformed", async (t) => {
  const { bin } = await fake(t);
  const body = JSON.stringify({ schema_version: 4, accounts: {} });
  const error = await rejection(
    getUsage({ bin, env: { FAKE_MODE: "print", FAKE_STDOUT: body, FAKE_EXIT: "0" } }),
  );
  assert.ok(error instanceof QuorgiMalformedError);
  assert.equal(error.stdout, body);
});

test("an older usage schema is rejected", async (t) => {
  const { bin } = await fake(t);
  const error = await rejection(
    getUsage({
      bin,
      env: {
        FAKE_MODE: "print",
        FAKE_STDOUT: JSON.stringify({ schema_version: 3, accounts: [] }),
        FAKE_EXIT: "0",
      },
    }),
  );
  assert.ok(error instanceof QuorgiError);
  assert.ok(error instanceof QuorgiSchemaError);
  assert.equal(error.name, "QuorgiSchemaError");
  assert.equal(error.code, "schema");
  assert.equal(error.expected, 4);
  assert.equal(error.received, 3);
  assert.match(error.message, /older/);
});

test("a newer usage schema is rejected", async (t) => {
  const { bin } = await fake(t);
  const error = await rejection(
    getUsage({
      bin,
      env: {
        FAKE_MODE: "print",
        FAKE_STDOUT: JSON.stringify({ schema_version: 5, accounts: [] }),
        FAKE_EXIT: "0",
      },
    }),
  );
  assert.ok(error instanceof QuorgiSchemaError);
  assert.equal(error.expected, 4);
  assert.equal(error.received, 5);
  assert.match(error.message, /older/);
});

test("an accounts schema other than 1 is rejected", async (t) => {
  const { bin } = await fake(t);
  const error = await rejection(
    listAccounts({
      bin,
      env: {
        FAKE_MODE: "print",
        FAKE_STDOUT: JSON.stringify({ schema_version: 2, accounts: [] }),
        FAKE_EXIT: "0",
      },
    }),
  );
  assert.ok(error instanceof QuorgiSchemaError);
  assert.equal(error.command, "accounts list");
  assert.equal(error.expected, 1);
  assert.equal(error.received, 2);
});

test("a missing binary is a spawn error naming the path", async (t) => {
  const { dir } = await fake(t);
  const bin = path.join(dir, "definitely-missing");
  const error = await rejection(getUsage({ bin }));
  assert.ok(error instanceof QuorgiError);
  assert.ok(error instanceof QuorgiSpawnError);
  assert.equal(error.name, "QuorgiSpawnError");
  assert.equal(error.code, "spawn");
  assert.equal(error.bin, bin);
  assert.ok(error.message.includes(bin));
  assert.match(error.message, /QUORGI_BIN/);
});

/** A hanging fake that records its pid, so a test can prove the call killed it. */
async function hanging(t: TestContext, ignoreSigterm = false): Promise<Hanging> {
  const { dir, bin } = await fake(t);
  const pidFile = path.join(dir, "pid");
  let seen: number | undefined;
  // A failed test must not leave the process behind either.
  t.after(() => {
    if (seen !== undefined) {
      try {
        process.kill(seen, "SIGKILL");
      } catch {
        // already gone
      }
    }
  });
  return {
    bin,
    env: {
      FAKE_MODE: "hang",
      FAKE_PIDFILE: pidFile,
      ...(ignoreSigterm ? { FAKE_IGNORE_SIGTERM: "1" } : {}),
    },
    pid: async () => {
      seen = await pidOf(pidFile);
      return seen;
    },
  };
}

interface Hanging {
  bin: string;
  env: NodeJS.ProcessEnv;
  /** The fake's pid, once the fake is running. */
  pid: () => Promise<number>;
}

/** The pid a hanging fake wrote, waiting for it to start. */
async function pidOf(pidFile: string): Promise<number> {
  for (let i = 0; i < 200; i += 1) {
    try {
      return Number(await readFile(pidFile, "utf8"));
    } catch {
      await sleep(25);
    }
  }
  assert.fail(`the fake never wrote ${pidFile}`);
}

/** True once no process has that pid any more. */
async function isGone(pid: number): Promise<boolean> {
  for (let i = 0; i < 200; i += 1) {
    try {
      process.kill(pid, 0);
    } catch {
      return true;
    }
    await sleep(25);
  }
  return false;
}

test("a hanging child is killed at the timeout", { timeout: 10_000 }, async (t) => {
  const { bin, env, pid } = await hanging(t);
  const started = Date.now();
  const outcome = rejection(getUsage({ bin, env, timeoutMs: 300 }));
  const childPid = await pid();
  const error = await outcome;
  const elapsed = Date.now() - started;
  assert.ok(error instanceof QuorgiError);
  assert.ok(error instanceof QuorgiTimeoutError);
  assert.equal(error.name, "QuorgiTimeoutError");
  assert.equal(error.code, "timeout");
  assert.equal(error.command, "get");
  assert.equal(error.timeoutMs, 300);
  assert.ok(await isGone(childPid), `process ${childPid} outlived the call`);
  // SIGTERM ends a well-behaved child at once; only the escalation would take a second.
  assert.ok(elapsed < 1100, `SIGTERM should have ended it at 300 ms, not after ${elapsed} ms`);
});

test("a child that ignores SIGTERM still dies at the timeout", { timeout: 10_000 }, async (t) => {
  const { bin, env, pid } = await hanging(t, true);
  const started = Date.now();
  const outcome = rejection(getUsage({ bin, env, timeoutMs: 300 }));
  const childPid = await pid();
  const error = await outcome;
  const elapsed = Date.now() - started;
  assert.ok(error instanceof QuorgiTimeoutError);
  assert.equal(error.timeoutMs, 300);
  assert.ok(await isGone(childPid), `process ${childPid} outlived the call`);
  assert.ok(elapsed >= 900, `escalation was too quick: ${elapsed} ms`);
});

test("an already-aborted signal rejects without spawning", async (t) => {
  const { dir } = await fake(t);
  const bin = path.join(dir, "definitely-missing");
  const controller = new AbortController();
  controller.abort();
  const error = await rejection(getUsage({ bin, signal: controller.signal }));
  assert.ok(error instanceof QuorgiError);
  assert.ok(error instanceof QuorgiAbortedError);
  assert.equal(error.name, "QuorgiAbortedError");
  assert.equal(error.code, "aborted");
  assert.equal(error.command, "get");
});

test("aborting a hanging call rejects with the abort error", { timeout: 10_000 }, async (t) => {
  const { bin, env, pid } = await hanging(t);
  const controller = new AbortController();
  const outcome = rejection(getUsage({ bin, env, signal: controller.signal }));
  const childPid = await pid();
  const aborted = Date.now();
  controller.abort();
  const error = await outcome;
  assert.ok(error instanceof QuorgiAbortedError);
  assert.equal(error.command, "get");
  assert.ok(Date.now() - aborted < 800, `SIGTERM should have ended the child at once, not after ${Date.now() - aborted} ms`);
  assert.ok(await isGone(childPid), `process ${childPid} outlived the call`);
});

test("aborting a child that ignores SIGTERM still kills it", { timeout: 10_000 }, async (t) => {
  const { bin, env, pid } = await hanging(t, true);
  const controller = new AbortController();
  const outcome = rejection(getUsage({ bin, env, signal: controller.signal }));
  const childPid = await pid();
  controller.abort();
  const error = await outcome;
  assert.ok(error instanceof QuorgiAbortedError);
  assert.ok(await isGone(childPid), `process ${childPid} outlived the call`);
});

for (const timeoutMs of [0, -1, Number.POSITIVE_INFINITY, Number.NaN]) {
  test(`timeoutMs ${String(timeoutMs)} is a TypeError`, async (t) => {
    const { bin } = await fake(t);
    await assert.rejects(getUsage({ bin, timeoutMs }), TypeError);
  });
}
