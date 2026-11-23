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

## openspec-mcp as a dependency

The server takes in a pinned openspec-mcp as a child process of its own and talks to it with an rmcp client;
see `crates/binone-openspec/README.md` (pinned commit, start/stop rules, unsupported operations).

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
- `[scheduler] interval_secs`: periodic processing interval.
- `[openspec] command, package_dir, args, data_dir`: run the pinned openspec-mcp as a
  child process (see `crates/binone-openspec/README.md`). Unset = not connected.

HTTP interface (no TLS in this build):

- `POST /key` (no body): 200 `{"key": "..."}` from an allowed source IP, otherwise 403.
- Everything else needs `Authorization: Bearer <key>` (401 otherwise):
  - `POST /graphql`: `serverInfo { version }`, drafts, submit (todo), list, detail, ...
  - `/mcp`: Streamable HTTP MCP with the same operations as tools.
  - A request without an `Origin` header is accepted; one with an `Origin` must be allowed.

The library crate `binone` holds the storage, progression rules, service layer,
scheduler, the `api` module and the external boundaries. bantou and memory are not
connected in this build and report that explicitly.
