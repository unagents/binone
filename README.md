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

## Server core (Rust)

`cargo build --release`, `cargo test`. The library crate `binone` holds the
storage (SQLite), progression rules, service layer, scheduler and the
boundaries to external services; `binone-server` runs the scheduler.
See `binone.example.toml` for the configuration file.
