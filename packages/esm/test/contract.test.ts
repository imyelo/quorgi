// The wrapper against the real `quorgi` binary, driven through a loopback stub that
// replays recorded provider bodies. No test here reaches a provider, and every test
// gets its own QUORGI_HOME.

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import type { IncomingMessage, ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import type { TestContext } from "node:test";

import {
  ACCOUNT_KEYS,
  ACCOUNTS_SCHEMA_VERSION,
  DECLARED_ACCOUNT_KEYS,
  getUsage,
  listAccounts,
  QuorgiFailedError,
  USAGE_SCHEMA_VERSION,
  WINDOW_KEYS,
} from "../src/index.ts";

const REPO_ROOT = path.resolve(import.meta.dirname, "../../..");
const FIXTURES = path.join(
  REPO_ROOT,
  "crates/providers/tests/fixtures/recorded/pen-2026-11-23",
);

/** The real binary, from QUORGI_BIN or the debug build. */
function binary(): string {
  const bin = process.env.QUORGI_BIN ?? path.join(REPO_ROOT, "target/debug/quorgi");
  assert.ok(
    existsSync(bin),
    `quorgi binary not found at ${bin}; run \`cargo build -p quorgi-cli\` first`,
  );
  return bin;
}

interface Stub {
  base: string;
  hits: () => number;
  close: () => Promise<void>;
}

/** Serves the recorded pen bodies; every request is counted. */
async function stub(t: TestContext): Promise<Stub> {
  const usage = await readFile(path.join(FIXTURES, "usage.json"));
  const upgrade = await readFile(path.join(FIXTURES, "upgrade.json"));
  let hits = 0;

  const respond = (res: ServerResponse, body: Buffer) => {
    res.writeHead(200, { "content-type": "application/json" });
    res.end(body);
  };

  const server = createServer((request: IncomingMessage, res: ServerResponse) => {
    hits += 1;
    if (request.method === "GET" && request.url === "/usage/summary") {
      respond(res, usage);
      return;
    }
    if (request.method === "POST" && request.url === "/public/upgrade-options") {
      respond(res, upgrade);
      return;
    }
    res.writeHead(404, { "content-type": "application/json" });
    res.end("{}");
  });

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });

  t.after(
    () =>
      new Promise<void>((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
      }),
  );

  const { port } = server.address() as AddressInfo;
  return {
    base: `http://127.0.0.1:${port}`,
    hits: () => hits,
    close: () =>
      new Promise<void>((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
      }),
  };
}

/** A temp QUORGI_HOME holding a config written by the test. */
async function home(t: TestContext, config: string): Promise<{ dir: string; env: NodeJS.ProcessEnv }> {
  const dir = await mkdtemp(path.join(tmpdir(), "quorgi-esm-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await writeFile(path.join(dir, "config.toml"), config);
  return { dir, env: { QUORGI_HOME: dir } };
}

/** One pen account pointing at a local base URL, with a file credential. */
async function penHome(t: TestContext, base: string): Promise<{ dir: string; env: NodeJS.ProcessEnv }> {
  const dir = await mkdtemp(path.join(tmpdir(), "quorgi-esm-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const session = path.join(dir, "session.json");
  await writeFile(session, JSON.stringify({ email: "user@example.invalid", token: "redacted-x" }));
  const config = [
    "[[accounts]]",
    'id = "pen-one"',
    'provider = "pen"',
    'label = "Pen One"',
    `credential = { kind = "file", name = ${JSON.stringify(session)} }`,
    `options = { base_url = ${JSON.stringify(base)} }`,
    "",
  ].join("\n");
  await writeFile(path.join(dir, "config.toml"), config);
  return { dir, env: { QUORGI_HOME: dir } };
}

const ACCOUNT_KEYS_SORTED = [...ACCOUNT_KEYS].sort();
const WINDOW_KEYS_SORTED = [...WINDOW_KEYS].sort();
const DECLARED_ACCOUNT_KEYS_SORTED = [...DECLARED_ACCOUNT_KEYS].sort();

test("a refresh against the recorded pen capture produces a v4 snapshot", async (t) => {
  const server = await stub(t);
  const { env } = await penHome(t, server.base);

  const envelope = await getUsage({ bin: binary(), env });

  assert.equal(envelope.schema_version, USAGE_SCHEMA_VERSION);
  assert.equal(envelope.accounts.length, 1);
  const account = envelope.accounts[0];
  assert.ok(account);
  assert.equal(account.account, "pen-one");
  assert.equal(account.status, "ok");
  assert.ok(account.windows.length >= 1, "at least one window");
  assert.deepStrictEqual(Object.keys(account).sort(), ACCOUNT_KEYS_SORTED);
  assert.equal(typeof account.observed_at, "string");
  assert.ok(server.hits() >= 1, "the stub was asked");

  for (const window of account.windows) {
    assert.deepStrictEqual(Object.keys(window).sort(), WINDOW_KEYS_SORTED);
    assert.equal(typeof window.id, "string");
    assert.equal(typeof window.kind, "string");
    if (window.resets_at !== null) assert.equal(typeof window.resets_at, "string");
    for (const amount of [window.used, window.limit, window.remaining]) {
      if (amount === null) continue;
      assert.equal(typeof amount.value, "number");
      const unit = amount.unit;
      if (typeof unit === "string") {
        assert.ok(["tokens", "credits", "requests", "searches", "unknown"].includes(unit));
      } else {
        assert.equal(typeof unit.usd, "string");
      }
    }
  }
});

test("cached-only makes no request, then a plain get does", async (t) => {
  const server = await stub(t);
  const { env } = await penHome(t, server.base);

  const cached = await getUsage({ bin: binary(), env, cachedOnly: true });
  assert.equal(cached.schema_version, USAGE_SCHEMA_VERSION);
  assert.equal(cached.accounts.length, 1);
  const unrefreshed = cached.accounts[0];
  assert.ok(unrefreshed);
  assert.equal(unrefreshed.status, "unavailable");
  assert.equal(unrefreshed.observed_at, null);
  assert.equal(server.hits(), 0);

  const fresh = await getUsage({ bin: binary(), env });
  assert.equal(fresh.accounts[0]?.status, "ok");
  assert.ok(server.hits() >= 1);
});

test("accounts list keeps declaration order and the declared key set", async (t) => {
  const config = [
    "[[accounts]]",
    'id = "pen-a"',
    'provider = "pen"',
    "",
    "[[accounts]]",
    'id = "pen-b"',
    'provider = "pen"',
    'enabled = false',
    "",
  ].join("\n");
  const { env } = await home(t, config);

  const envelope = await listAccounts({ bin: binary(), env });

  assert.equal(envelope.schema_version, ACCOUNTS_SCHEMA_VERSION);
  assert.deepStrictEqual(
    envelope.accounts.map((account) => account.id),
    ["pen-a", "pen-b"],
  );
  for (const account of envelope.accounts) {
    assert.deepStrictEqual(Object.keys(account).sort(), DECLARED_ACCOUNT_KEYS_SORTED);
  }
  assert.equal(envelope.accounts[1]?.enabled, false);
});

test("an invalid config fails with exit code 2 and the CLI's stderr", async (t) => {
  const { env } = await home(t, '[[accounts]\nid = "x"\n');

  await assert.rejects(getUsage({ bin: binary(), env }), (error: unknown) => {
    assert.ok(error instanceof QuorgiFailedError);
    assert.equal(error.code, "failed");
    assert.equal(error.command, "get");
    assert.equal(error.exitCode, 2);
    assert.match(error.stderr, /invalid config/);
    return true;
  });
});

test("an unknown account fails with exit code 2", async (t) => {
  const { env } = await home(t, '[[accounts]]\nid = "a"\nprovider = "codex"\n');

  await assert.rejects(
    getUsage({ bin: binary(), env, account: "nope" }),
    (error: unknown) => {
      assert.ok(error instanceof QuorgiFailedError);
      assert.equal(error.exitCode, 2);
      assert.equal(error.command, "get");
      return true;
    },
  );
});
