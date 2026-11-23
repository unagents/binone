# binone

A task-driven supporter that works on top of bantou and openspec-mcp.
The user registers a request; binone carries it forward without further instructions.

## Layout

- `prototype/`: static HTML prototypes of the client screens (appearance only; dummy data).
  - `swimlane.html`: swimlane (kanban) of requests by lane
  - `request-register.html`: request registration with the drafting-assistant chat
  - `request-list.html`: request list and request status
  - `notification.html`: notifications

## Documents

Domain knowledge and design documents (requirements, design, architecture, server spec)
are kept outside this repository, in the project's knowledge vault.
Environment-specific information (hosts, addresses) is not stored here.

## Planned stack

- Client: Tauri, Nuxt 4, TypeScript, Tailwind CSS, Nuxt UI
- Server: Rust (GraphQL endpoint for the client screens, MCP tools for agents)

## openspec-mcp connection

openspec-mcp runs on its own (Streamable HTTP). The server connects to it as an MCP client (rmcp);
the endpoint is a setting of the installation (`[openspec]` in `binone.example.toml`).

- No `endpoint`: the boundary stays "not connected".
- `endpoint` set but unreachable, dropped or not answering: calls fail as "external service unavailable"
  (`connect_timeout_ms` / `call_timeout_ms` bound every connect and call). Other operations such as
  saving drafts keep working.
- `new` creates something in openspec-mcp and cannot be redone. If its request may have been sent and no answer
  came back (connection lost, or `call_timeout_ms` passed), the call fails as "external outcome unknown"
  (`EXTERNAL_OUTCOME_UNKNOWN`), not "unavailable"; it is never resent automatically. A failure before sending
  (cannot connect) stays "external service unavailable". `list` and `status` only read and stay "unavailable".
  A `new` sent over a connection that died while idle cannot be told apart from one that was sent, so it is
  also held as "outcome unknown" (the request may be left pending until it is checked).
- A connection is made when a call needs it and dropped when a call shows it is broken; the next call connects again.
  There is no reconnect loop.
- openspec-mcp has the tools `list`, `new` and `status` only. These work through the endpoint
  (`OpenSpecRemote::list` / `new_change` / `status_of`). Operations that need more (schema, instruction,
  artifact register/get, version identification, conversation link) are refused with an error that says
  `unsupported_by_openspec_mcp`; they are never reported as "no history" or "done".
- No header is sent by default. `OpenSpecRemote::with_header_hook` is the place to add headers when a connection is made.

### Checking against a real openspec-mcp (manual)

`OpenSpecRemote::check_tools` compares the endpoint's tool names with what binone calls (`list`, `new`, `status`).
`tests/live_openspec.rs` does that and calls `list` / `status` for real (ignored by default):
`BINONE_LIVE_OPENSPEC_ENDPOINT=http://<host>:<port>/mcp cargo test --test live_openspec -- --ignored --nocapture`.
It prints the tool names, the counts and the items it could read, and says which tool / argument / item differs.
If `list` returns 0 changes, `status` is not called and the last output line says `status は未確認`.
`new` is tested only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1` (it creates `binone-live-test-<time>`; there is no delete tool);
it then calls `status` on that name and reads the answer into binone's type.
Without the endpoint variable the test panics instead of passing.

Environment variables of the live test:

| Variable | Meaning |
|---|---|
| `BINONE_LIVE_OPENSPEC_ENDPOINT` | Streamable HTTP endpoint (required) |
| `BINONE_LIVE_OPENSPEC_STORE` | store id passed to every call (default: `default`) |
| `BINONE_LIVE_OPENSPEC_ALLOW_NEW` | `1` runs the `new` check |

Arguments binone sends (every tool takes `{store, args}`; `args` is what follows the CLI command):

- `list`: `["--json"]` (answer: `{"changes":[{"name":..}],"root":{..}}`; `root` is not used)
- `new`: `[<name>, "--description", "..."]` (after `openspec new change`)
- `status`: `["--change", <name>, "--json"]` (`OpenSpecRemote::status_of_change`); a positional name fails

openspec-mcp returns the CLI's stdout as one text content and, if the CLI printed on stderr, a further
content starting with `stderr:`. `isError: true` is a CLI failure; its text (stderr included) goes into the error.
On success only the stdout text is read as JSON; the stderr text is kept in `ToolOutput::stderr`.

To run the live test without a real openspec-mcp, start the stand-in (same input/answer shapes, in memory,
127.0.0.1 only) and point the endpoint at the URL it prints:
`cargo run --example mock_openspec`.

## Server (Rust)

Build: `cargo build --release` (binary `target/release/binone-server`). Test: `cargo test`.
Lint: `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.

Run: `binone-server <config.toml>` (or `BINONE_CONFIG=<file>`; without a file the
defaults are used: loopback only, port 47610, `binone.db` in the working directory).
See `binone.example.toml`. Main settings:

- `[server] addr, port`: listen address and port (default 127.0.0.1:47610).
- `[storage] db_path`: the SQLite file (requests, lanes, waits, intakes, key hashes).
- `[keys] allowed_ranges`: source IP ranges (CIDR) that may obtain a key. Empty = nobody.
- `[http] allowed_origins`: Origins accepted when an Origin header is sent.
- `[http] allowed_hosts`: `Host` header values accepted on `/mcp` (default: `localhost`,
  `127.0.0.1`, `::1`; an empty list also means loopback only). A remote client that
  reaches the server by name or address needs that value here, e.g.
  `allowed_hosts = ["localhost", "127.0.0.1", "::1", "binone.example.test:47610", "192.0.2.10:47610"]`.
  A key is still required, and the Origin rule still applies.
- `[scheduler] interval_secs`: periodic processing interval.
- `[openspec] endpoint, connect_timeout_ms, call_timeout_ms, store`: connection to the stand-alone
  openspec-mcp (see "openspec-mcp connection" above). No `endpoint` = not connected.

HTTP interface (no TLS in this build):

- `POST /key` (no body): 200 `{"key": "..."}` from an allowed source IP, otherwise 403.
- Everything else needs `Authorization: Bearer <key>` (401 otherwise):
  - `POST /graphql`: `serverInfo { version }`, drafts, submit (todo), list, detail, ...
  - `/mcp`: Streamable HTTP MCP with the same operations as tools.
  - A request without an `Origin` header is accepted; one with an `Origin` must be allowed.

The library crate `binone` holds the storage, progression rules, service layer,
scheduler, the `api` module and the external boundaries. bantou and memory are not
connected in this build and report that explicitly.
