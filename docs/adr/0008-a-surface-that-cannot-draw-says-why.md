# A surface that cannot draw says why on stdout, not on stderr

Herdr renders quorgi twice: the tab bar splices the stdout of `quorgi tabbar` into a slot, and the popup is a terminal running `quorgi pane`. Neither shows stderr. Every program-level failure — a config that does not parse, no config at all, no enabled account, a data directory that cannot be created, a panic, a TUI that cannot take the terminal — was written to stderr and exited non-zero, so stdout stayed empty and both surfaces looked exactly like quorgi not being installed. A provider failure never had this problem: it becomes a row with a marker (`auth!`, `!`, `cfg!`), which is why the asymmetry went unnoticed.

## Decision

A rendering surface always prints something a person can act on, on stdout, and its exit code reports only whether the invocation itself was wrong.

- The tab bar prints one line and exits 0 in every state: `quorgi: invalid config · doctor`, `quorgi: no config · setup`, `quorgi: no accounts · add`, `quorgi: no data yet`, `quorgi: internal error · doctor`. The diagnostic detail still goes to stderr, which Herdr keeps in a log. A panic is caught at the command boundary so the slot cannot go blank, and a configured `budget_cells = 0` keeps its silence, because that is a request for no line rather than a failure to print one.
- The pane draws its own blocker: a card in the ledger's own idiom with the reason, the details and the command, and a footer offering `q close · r retry`. `r` runs startup again, so fixing the file in another window brings the numbers into the same popup. On a pipe the same state is text, and a TUI that cannot start restores the terminal and writes the reason to stdout before exiting.
- A startup failure is a value (`StartupProblem`: a tab-sized phrase, the message, the command), not an `ExitCode`, because three surfaces word it for three readers. Its one-line form takes the fix's verb only (`doctor`, `setup`, `add`): a tab slot is 32 cells by default and the line's own prefix already says `quorgi`.
- `get` and `refresh` keep stdout/stderr as they were: they are one-shot commands whose stderr a person reads, and their exit code is the contract. A missing config file stays a hint there, not a failure.

## Consequences

- A surface can no longer distinguish "broken" from "nothing configured" by silence; each state has words, and the words live in one place because two surfaces print them.
- The tab bar's diagnostic moved from "exit 2 with the reason" to "one line plus a log entry". Anything scripting `quorgi tabbar` for its exit code has to read the line instead; `get --json` remains the scriptable surface.
- The pane grows a second frame family — the blocker card — that shares the ledger's width, margin and card machinery, so a narrow terminal draws it as the same card the accounts use.
- Empty and broken states are drawn, so a spinner or a stale frame is never mistaken for either.
