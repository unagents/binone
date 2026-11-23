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
- `create`, `change`, `update` (and the old `new`) change state in openspec-mcp and cannot be redone. If their
  request may have been sent and no answer came back (connection lost, `call_timeout_ms` passed, or an answer
  binone cannot read), the call fails as "external outcome unknown" (`EXTERNAL_OUTCOME_UNKNOWN`), not
  "unavailable"; it is never resent automatically. A failure before sending (cannot connect, the tool list cannot
  be read) stays "external service unavailable". A request sent over a connection that died while idle cannot be
  told apart from one that was sent, so it is also held as "outcome unknown". `isError: true` is the other side's
  failure: its text goes into the error and it is not "unknown". Reading calls (`list`, `status`) stay "unavailable".
- A connection is made when a call needs it and dropped when a call shows it is broken; the next call connects again.
  There is no reconnect loop.
- openspec-mcp comes in two forms, told apart by the tool list and each tool's input schema (read once per
  connection, `OpenSpecRemote::tool_set`):
  - 1.0.0: `list` (input `store`, `args`), `new`, `status`.
  - newer: `list` (input `store`, `artifact`, `filter`), `create`, `change`, `update`, `status`; no `new`.

  binone's methods (the answer of each is one JSON text; a typed value comes back):

  | Method | Tool and input | Result |
  |---|---|---|
  | `list_requirements(filter?)` | `list` `{artifact:"requirement", filter?}` | `Vec<RequirementSummary>` (`id`, `title`, `status`, `change`, `updatedAt`; no body; an item that is absent is `None`) |
  | `list_changes(filter?)` | `list` `{artifact:"changes", filter?}`; against the 1.0.0 form `list` `{args:["--json"]}` (no filter possible) | `Vec<ChangeSummary>` |
  | `create_requirement` | `create` `{artifact:"requirement", title, body, status?, change?}` | document id |
  | `create_artifact` | `create` `{artifact:<proposal, specs, ..>, change, body, capability?}` | document id |
  | `create_change` | `change` `{name, description?, goal?, schema?}` | change name |
  | `update_requirement(id, ..)` | `update` `{artifact:"requirement", id, status?, change?, title?, body?}` (only given items are sent) | document id |
  | `status_of_change` / `status_of` | `status` `{args}` | CLI stdout / stderr |
  | `new_change` (deprecated) | `new` `{args}` | CLI stdout / stderr; works only while the endpoint offers `new`; will be removed |

  An operation whose tool or input the endpoint does not offer is not sent. It fails with an error that reads
  `openspec-mcp 未対応: tool `create` ...` (kind `unsupported_by_openspec_mcp`, detail lists the offered tools). If the
  input schema of `list` names neither `artifact` nor `args`, the newer form is tried and a refusal is reported the same way.
- Operations that need something no form has (schema, instruction, artifact register/get, version identification,
  conversation link) are refused with an error that says `unsupported_by_openspec_mcp`; they are never reported as
  "no history" or "done".
- No header is sent by default. `OpenSpecRemote::with_header_hook` is the place to add headers when a connection is made.

### Checking against a real openspec-mcp (manual)

`OpenSpecRemote::check_tools` compares the endpoint's tool names with what binone calls (`list`, `status`, and `new`
or `create` + `change` + `update`).
`tests/live_openspec.rs` does that and calls the change list / `status` for real, and the requirement list when the
endpoint offers the newer `list` (ignored by default):
`BINONE_LIVE_OPENSPEC_ENDPOINT=http://<host>:<port>/mcp cargo test --test live_openspec -- --ignored --nocapture`.
It prints the tool names, the counts and the items it could read, and says which tool / argument / item differs.
If `list` returns 0 changes, `status` is not called and the last output line says `status は未確認`.
Creating and changing is tested only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1`. With the newer form it creates one
requirement, updates its title and checks that the requirement list shows it (the id is printed); with the 1.0.0 form
it creates the change `binone-live-test-<time>` with `new` and calls `status` on that name. There is no delete tool.
If the endpoint lacks what a check needs, one line says `NOT RUN` and nothing is created.
Without the endpoint variable the test panics instead of passing.

Environment variables of the live test:

| Variable | Meaning |
|---|---|
| `BINONE_LIVE_OPENSPEC_ENDPOINT` | Streamable HTTP endpoint (required) |
| `BINONE_LIVE_OPENSPEC_STORE` | store id passed to every call (default: `default`) |
| `BINONE_LIVE_OPENSPEC_ALLOW_NEW` | `1` runs the create / update check (`new` on a 1.0.0 endpoint) |

Arguments binone sends to the 1.0.0 form (every tool takes `{store, args}`; `args` is what follows the CLI command):

- `list`: `["--json"]` (answer: `{"changes":[{"name":..}],"root":{..}}`; `root` is not used)
- `new`: `[<name>, "--description", "..."]` (after `openspec new change`)

`status` takes `{store, args}` in both forms: `["--change", <name>, "--json"]`
(`OpenSpecRemote::status_of_change`); a positional name fails.

openspec-mcp returns the CLI's stdout as one text content and, if the CLI printed on stderr, a further
content starting with `stderr:`. `isError: true` is a CLI failure; its text (stderr included) goes into the error.
On success only the stdout text is read as JSON; the stderr text is kept in `ToolOutput::stderr`.

To run the live test without a real openspec-mcp, start the stand-in (same input/answer shapes, in memory,
127.0.0.1 only) and point the endpoint at the URL it prints:
`cargo run --example mock_openspec` (1.0.0 form) or `MOCK_OPENSPEC_FORM=v2 cargo run --example mock_openspec` (newer form).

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
