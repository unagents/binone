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

- The program runs under the `openspec-reaper` sidecar (bin of this crate; it is looked up next to the
  running executable, or set `OpenspecConfig::reaper`; ship both binaries together).
  Command: `openspec-reaper -- node <dest>/bin/openspec-mcp.mjs --data-dir=<data_dir>` (cwd `<dest>`).
- Environment: cleared. Only `child::PASS_ENV` is passed on from binone's own environment: `PATH HOME TMPDIR LANG LC_ALL TZ`,
  `HTTP_PROXY HTTPS_PROXY NO_PROXY ALL_PROXY` (and lower case), `SSL_CERT_FILE SSL_CERT_DIR NODE_EXTRA_CA_CERTS`, `XDG_*`;
  plus `HOST`/`PORT` (and `NITRO_HOST`/`NITRO_PORT`) and `OpenspecConfig::extra_env`. Nothing else (no API keys, no binone settings).
  A proxy URL is passed as it is, credentials in it included. Default host `127.0.0.1`, a free port picked at start; `/mcp` is the path.
  `data_dir` belongs to binone (openspec-mcp's own store; binone's requests stay in SQLite).
- Ready = the port accepts a connection and the MCP `initialize` succeeds, within `ready_timeout`.
  stdout/stderr of the child go to `tracing` (target `openspec-mcp`).
- A start is cancel-safe: if the caller's future is dropped while the child starts, the state goes back to
  `NotStarted` (the half-started child is torn down by the sidecar) and the next call starts normally.
- The state lock (a std mutex) is never held across a start, a stop or a call. While a start runs, `status()` returns
  `Starting`, other calls and `start()` fail at once with `Unavailable{Starting}`, and `shutdown()` returns at
  once (what the start brings up is stopped when it is ready). `start()` and calls after `shutdown()` return
  `Unavailable{ShutDown}`: a stopped service is not restarted; create a new `OpenspecService`.
- Start failure (node missing/old, pin mismatch, sidecar missing, exited before listening, not ready,
  initialize failed) -> `Unavailable{reason, detail}`, recorded in `status()`. The next call retries once
  `restart_backoff` (5 s) has passed; within it the recorded error is returned at once. No background restart loop.
- A call that gets no answer within `call_timeout` (60 s) -> `Unavailable{Timeout}`; the child is killed and
  restarted by a later call. A child that exits during a call -> `Unavailable{Crashed}` (the call does not wait for
  the transport's own retries). After `shutdown()` calls return `Unavailable{ShutDown}`, never `Crashed`.
- Stop and no leftovers: `shutdown()`, drop, and the death of binone (even SIGKILL) all close the pipe the sidecar
  holds; the sidecar then sends SIGTERM to the program's process group, SIGKILL after 2 s, and exits. When the program
  exits on its own, the sidecar kills what it left in the group. So grandchildren do not outlive binone.
  Tested with a mock that starts a grandchild (shutdown, drop, host SIGKILL). Limits: this relies on the sidecar
  surviving; if the sidecar itself is SIGKILLed from outside, only the program leader is killed (Linux
  `PDEATHSIG`) and grandchildren of it can stay; on non-Linux the leader is not killed either. Drop does
  not wait for the teardown (it finishes within ~2 s). Unix only.
- Pin check: the marker `.binone-pinned-commit` is a statement written by the fetch script. If `<dest>/.git`
  exists, `git rev-parse HEAD` must also equal the pinned commit. An installed copy without `.git` is checked by the
  marker alone (self-declared).

## Using it from the server (root crate)

The root `Cargo.toml` has this crate as a workspace member (`cargo test` at the root builds and tests it).
It is not used by a handler yet. When the server uses it:
- depend on it with `binone-openspec = { path = "crates/binone-openspec" }`;
- build with `cargo build --workspace --release` so `openspec-reaper` is built next to `binone-server`
  (`target/release/`), and install the two binaries into the same directory. The default sidecar path is
  `openspec-reaper` next to the running executable; to put it elsewhere set `OpenspecConfig::reaper`
  (a server setting, once the root config has one).
- a missing sidecar is `Unavailable{ReaperMissing}` (kind `external_unavailable`), not a crash; the rest of the server keeps running.

## Known limits

- The free port is chosen by binding and releasing it; another process could take it before the child binds
  (shows up as `ExitedEarly`/`NotReady`; the next call retries).
- The child's HTTP port has no authentication and listens on loopback: any local process of the host can call it.
- Calls to one child are not queued or limited by binone.
- No automatic restart in the background: a down child is restarted by the next call after `restart_backoff`.
- stdout/stderr lines of the child are logged as they are (a very long line is read in full).
- A stopped service cannot be restarted (new `OpenspecService` instead); `status()` after `shutdown()` stays `Stopped`.
- Unix only (process groups, signals, `/proc` in tests).
- The real openspec-mcp is not exercised here (node >= 24 needed); only the launch contract is tested, with a mock.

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

`cargo test` (no node needed). The child is the `mock-openspec` example (`examples/`), a small rmcp
server with the same launch contract (HOST/PORT, `/mcp`, tools list/new/status); its dependencies are
dev-dependencies. The `host-harness` example stands in for binone to test a SIGKILLed host. The real openspec-mcp has **not** been run (node here is v22).

## Wiring

This crate has no own `[workspace]`; add it as a member of the server workspace
(`crates/*`). Hold `Option<OpenspecService>` in the server state; call the methods where a request needs
OpenSpec. Not wired into any handler yet; the bantou MCP client and memory relay stay "not connected".
