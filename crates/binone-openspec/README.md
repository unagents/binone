# binone-openspec

binone takes in openspec-mcp (TypeScript) as a dependency:
a **pinned build run as binone's own child process**, reached with an **rmcp client** over
Streamable HTTP. binone does not hold, and never connects to, the address of any other,
separately running openspec-mcp.

## Pin

| | |
| --- | --- |
| repo | openspec-mcp (clone URL is given at fetch time, not stored; read only: clone, never commit/push) |
| commit | `c2b42c9189a9512ed1d9a7911472faad1b064041` |
| node | `>= 24` (openspec-mcp `engines`) |

Source of truth: `openspec-mcp.pin`; the constant `PINNED_COMMIT` must equal it (a test checks).
`scripts/fetch-openspec-mcp.sh <dest> <repo-url>` (or `OPENSPEC_MCP_REPO`) clones, checks out that commit, runs `npm ci && npm run build`,
and writes `<dest>/.binone-pinned-commit`. Before starting, binone checks that marker and `node --version`;
a mismatch is an error (`PinMismatch` / `NodeTooOld`), not a start.

## Child process

- Command: `node <dest>/bin/openspec-mcp.mjs --data-dir=<data_dir>` (cwd `<dest>`), env `HOST`/`PORT`
  (and `NITRO_HOST`/`NITRO_PORT`). Default `127.0.0.1` and a free port picked at start; `/mcp` is the MCP path.
  `data_dir` belongs to binone (openspec-mcp's own store; binone's requests stay in SQLite).
- Ready = the port accepts a connection and the MCP `initialize` succeeds, within `ready_timeout`.
  stdout/stderr of the child go to `tracing` (target `openspec-mcp`).
- Start failure (node missing/old, pin mismatch, spawn failed, exited before listening, not ready,
  initialize failed) -> `OpenspecError::Unavailable { reason, detail }`. It is recorded; `status()` shows it.
  The next tool call retries the start once `restart_backoff` (5 s) has passed; within it the recorded error is
  returned at once. No restart loop runs in the background.
- Abnormal exit: detected on the next call or `status()`; reported as `Unavailable { Crashed }`, then restarted as above.
- Calls are plain async calls; a failed or down child never blocks or panics other work in binone.
- Stop: `shutdown()` sends SIGTERM to the child's process group, SIGKILL after 3 s, and reaps it.
  Dropping the service also kills it (`kill_on_drop`). On Linux the child is also given `PR_SET_PDEATHSIG=SIGKILL`,
  so it dies when binone itself is killed with SIGKILL. (macOS has no equivalent: there, only `shutdown`/drop/SIGTERM
  paths clean up; a `kill -9` of binone can leave the child.)

## Errors (`OpenspecError::kind()`)

| kind | when |
| --- | --- |
| `external_unavailable` | the child cannot start / is down / the call could not reach it |
| `external_tool_failed` | the child answered `isError` (the openspec CLI failed) |
| `unsupported_by_openspec_mcp` | the operation needs something openspec-mcp lacks (below) |

None is ever turned into "0 histories" or "step done".

## Operations

Work through the child: `list`, `new_change`, `status_of` (openspec-mcp's three tools).

Unsupported by openspec-mcp at the pinned commit (`OpenspecError::Unsupported`; nothing is added to openspec-mcp):

| operation | missing in openspec-mcp |
| --- | --- |
| `schema_get` (schema/steps a request names) | custom schema support: schema fixed to `spec-driven`, no tool returns a schema |
| `schema_register` | same: no way to register a custom schema |
| `instruction_get` | no instruction tool (only list/new/status are MCP tools) |
| `artifact_register` | artifact registration entry not implemented (its README) |
| `artifact_get` | no tool returns artifact bodies |
| `version_identify` | no version identification (store rows carry an mtime only) |
| `conversation_link_register` / `conversation_link_get` | no request <-> conversation-id link (no tool, no storage) |

## Tests

`cargo test` (no node needed). The child is `mock-openspec` (`src/bin/mock_openspec.rs`), a small rmcp
server with the same launch contract (HOST/PORT, `/mcp`, tools list/new/status). `host-harness` stands in for
binone to test a SIGKILLed host. The real openspec-mcp has **not** been run (node here is v22).

## Wiring

This crate has no own `[workspace]`; add it as a member of the server workspace
(`crates/*`). Hold `Option<OpenspecService>` in the server state; call the methods where a request needs
OpenSpec. Not wired into any handler yet; the bantou MCP client and memory relay stay "not connected".
