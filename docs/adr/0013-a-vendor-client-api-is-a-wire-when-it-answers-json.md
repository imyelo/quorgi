# A vendor's own client API is a wire when it answers JSON

pen.dev publishes a CLI and a desktop app, and no usage API. Every number its plans
meter — image generations, agent days, the hosted-model credit, parallel agents — is
visible only inside its own clients. The choice was to add the provider by reading the
endpoint those clients already call, or not to add it at all.

## Decision

Read it. The endpoint qualifies as a wire under four conditions, all of which it meets:

- the credential is one another tool already stores, read-only — here
  `~/.pencil/session-desktop.json`, written by the desktop app;
- the answer is machine-readable JSON whose shape is fixed — period, reset moment, and
  one entry per metered feature with `used`, `limit`, `remaining`;
- failure is stated rather than inferred — `401` with a JSON body, `429`, `5xx`, or a
  malformed success body, never a guess made from a page written for a browser;
- reading it does not require pretending to be the web app: no browser cookie and no
  HTML parse. The one POST is the vendor's own JSON call with an empty body, which is
  how its own client asks for the same answer.

DeepSeek's adapter declined a path that failed the last two conditions — a browser
session token against an endpoint only the web app calls. The difference is the conditions,
not the prestige of the endpoint. A `path: "/api/usage/summary"` compiled into
`Pen.app` and called by the app's own client is a contract the vendor maintains for
itself; it is simply not one it promised to anyone else.

The app's client strips an `/api` prefix when the host starts with `api.`, so the
address on the wire is `/usage/summary`. The adapter asks where the answer actually
lives, and its module note records why.

## Consequences

- When the shape changes, the adapter loses fields rather than inventing them: a 2xx
  body it cannot read is `unavailable`, and a feature without a numeric limit is not a
  window. Nothing silently becomes zero.
- The plan name comes from a second call (`/public/upgrade-options`). That call is
  tolerated as absent: losing a label must never cost the numbers.
- No refresh token exists and the token carries no readable expiry, so the credential
  is read and never rotated (ADR-0001). An expired session is `auth!` beside the last
  known counts.
- If pen.dev publishes a key-based usage API, prefer it; the documented `PEN_CLI_KEY`
  is the natural candidate, and is unverified against this endpoint today.
- The terms of use prohibit hacking, reverse-engineering or interfering with the
  service, and scraping or bulk-exporting datasets from it (§3). Two separate acts are
  in play, and only one of them is settled. Reading one's own account's counters over
  the route the vendor's own clients call is neither scraping nor a dataset, but it is
  not blessed either — a grey area, not a granted right. Finding that route meant
  reading the client bundled in `Pen.app`, which is closer to the thing §3 names; that
  act is done, and this record is where it is admitted rather than repeated. The
  operational rule that follows: if the route ever answers 401 or 404, the provider is
  finished. It is not rescued by driving a browser session, and it is not re-found by
  taking the bundle apart again. A wire that needs a login is the one this repository
  already declined.
- A team workspace reports per organization. The adapter reads the personal
  organization, which is what the endpoint answers without `?organizationId=`; whether
  a workspace id can be passed through the same credential is unverified, so
  `organizationId` is a future option rather than a second provider.
