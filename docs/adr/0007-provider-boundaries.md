# Provider identity follows the wire and the credential, not the brand

Qianwen AI and Alibaba Bailian look like one platform under two names. They share the
console gateway: the same `BroadScopeAspnGateway` action, `sfm_bailian` product,
`p_efm` / `ONE_CONSOLE` / `protocol: V2` context, Zelda `DataV2` envelope, and the same
`/tokenplan/personal/api/v2/usage` string. A live probe of both hosts without a
credential answered the same `BailianGateway.Login.NotLogined`, and the Qianwen host
also dispatches a Bailian-named coding-plan API.

They are still separate products at the points that matter to quorgi:

- the host (`cs-data.qianwenai.com` vs `bailian-cs.console.aliyun.com`);
- the `consoleSite` tenant tag (`QIANWENAI` vs `BAILIAN_ALIYUN`, with the live
  international spelling `MODELSTUDIO_ALBABACLOUD` — including its historical typo);
- the root credential (Qianwen's ~48-hour OAuth device token with no refresh vs
  Bailian's Alibaba AK/SK);
- the balance (Qianwen's flat-API `BssOpenAPI-V3` call; the `bl` CLI has no balance
  call at all);
- the plan model (personal Token Plan is monthly-only on QIANWENAI; the 5-hour and
  weekly windows belong to Bailian and team surfaces).

Qoder is a third, unrelated stack: its `/usage` reads Qoder Plan Credits from an
encrypted, signed API, and its Qianwen integration is BYOK only. It is not a quota
source for either platform.

## Decision

Keep one provider id per wire-and-credential surface. Share protocol helpers when a
second provider needs them; do not merge providers behind a flag.

- `qianwen` keeps its device-flow credential, flat-API mint and balance.
- A future `bailian` provider shares the gateway URL/form/envelope/`per*` reader, but
  brings its own AK/SK RPC signer and its own plan catalog. It may start without a
  balance.
- A Qianwen managed token is not assumed to work on `bailian-cs`. Cross-tenant
  acceptance is unverified; `consoleSite` may bind the account.
- Qoder is never used as a proxy for Qianwen or Bailian quota.

## Consequences

- The gateway mechanics are extracted, not copied, when the second provider lands.
- The 5-hour window is not invented for Qianwen personal plans; the live contract is
  monthly, weekly is legacy, and a capture that adds fields is read rather than
  dropped.
- A brand change does not automatically create a provider, and a shared backend does
  not automatically merge two.
