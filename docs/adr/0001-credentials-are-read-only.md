# Credentials are read-only; quorgi never refreshes them

quorgi reuses credentials its owner already maintains, reading them and never writing back. Refreshing is where that breaks: the Codex CLI refreshes its access token through `auth.openai.com/oauth/token`, which rotates the refresh token, and it persists the result with a compare-and-save against the file it originally read. A second client that refreshes therefore either invalidates the owner's token server-side or loses that race silently. So we never refresh: an expired token or a 401 becomes `Unauthenticated`, the last good values stay on display, and the owner's own tool keeps the credential current.

Consequences: a snapshot degrades to `auth!` whenever the owning tool has not run recently, and every surface has to make that state legible. Adding refresh later requires a credential copy the owner's tool cannot invalidate — a new decision, not a tweak.

A credential quorgi obtains through its own login is not covered by this ADR: there is no owner to race. [ADR-0006](0006-managed-credentials.md) defines that narrow exception, along with read-only keychain credentials.
