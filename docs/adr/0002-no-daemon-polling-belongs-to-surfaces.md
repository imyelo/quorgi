# No background daemon; every poll is triggered by a surface

Several surfaces want the numbers refreshed on a timer, and one daemon would be the obvious way to deliver that. We keep no background process: each surface polls on its own schedule, and the shared request coordination — one lock per account, `last_attempt_at`, backoff — collapses concurrent polls into a single request. Every network request must trace back to a visible action, and killing a surface must never leave a stray process behind.

Consequences: nothing is fresh unless some surface is running; coordination state has to stay correct across processes with no arbiter; and a surface's interval is a real parameter of data freshness, not an implementation detail.

A host may reap a command's whole process group as soon as the command exits (Herdr 0.9.5 does this for its tab-bar commands). A surface-triggered refresh therefore runs in its own process group, so it can outlive the command that started it. That does not make it a daemon: it performs one account's one refresh and exits. The rule this ADR keeps is that every request still traces back to a visible surface action, not that the child must die with the invocation that spawned it.
