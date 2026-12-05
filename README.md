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
  | `status_of_change(store, change)` | `status` `{store, args:["--change", <name>, "--json"]}`; like `show`, not sent when the endpoint offers no `status` (or one whose input lacks an item) | `ChangeStatus` (`changeName`, `isComplete`, `artifacts[{id, status}]`); an answer that does not fit is an error |
  | `status_of` | `status` `{args}` (the store of the configuration) | CLI stdout / stderr |
  | `new_change` (deprecated) | `new` `{args}` | CLI stdout / stderr; works only while the endpoint offers `new`; will be removed |

  An operation whose tool or input the endpoint does not offer is not sent. It fails with an error that reads
  `openspec-mcp 未対応: tool `create` ...` (kind `unsupported_by_openspec_mcp`, detail lists the offered tools). If the
  input schema of `list` names neither `artifact` nor `args`, the newer form is tried and a refusal is reported the same way.
- Operations that need something no form has (schema, instruction, artifact register, conversation link) are
  refused with an error that says `unsupported_by_openspec_mcp`; they are never reported as empty or "done".
  openspec-mcp keeps no history, so binone does not ask it for one: a request's history is binone's and bantou's.
- No header is sent by default. `OpenSpecRemote::with_header_hook` is the place to add headers when a connection is made.

### Checking against a real openspec-mcp (manual)

`OpenSpecRemote::check_tools` compares the endpoint's tool names with what binone calls (`list`, `status`, and `new`
or `create` + `change` + `update`).
`tests/live_openspec.rs` does that and calls the change list / `status` for real, and the requirement list when the
endpoint offers the newer `list` (ignored by default):
`BINONE_LIVE_OPENSPEC_ENDPOINT=http://<host>:<port>/mcp cargo test --test live_openspec -- --ignored --nocapture`.
It prints the tool names, the counts and the items it could read, and says which tool / argument / item differs.
If `list` returns 0 changes, `status` is not called and the last output line says `status は未確認`.
With `BINONE_LIVE_OPENSPEC_STATUS_CHANGE=<change>` (a change that has a proposal.md) it also checks that `status` of
that change says `done` for `proposal` (binone reads `done` as "the file is there"); without it, one line says that
check is `NOT RUN`.
Creating and changing is tested only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1`. With the newer form it creates one
requirement, updates its title and checks that the requirement list shows it (the id is printed), then creates the
change `binone-live-test-<time>` and its proposal, whose text starts with a frontmatter block (`---` lines around YAML),
and checks that `status` says `done` for `proposal` and that `show` returns the text as written, the block at its head
(openspec-mcp accepts a frontmatter and gives it back); with the 1.0.0 form
it creates the change `binone-live-test-<time>` with `new` and calls `status` on that name. There is no delete tool.
If the endpoint lacks what a check needs, one line says `NOT RUN` and nothing is created.
Without the endpoint variable the test panics instead of passing.

Environment variables of the live test:

| Variable | Meaning |
|---|---|
| `BINONE_LIVE_OPENSPEC_ENDPOINT` | Streamable HTTP endpoint (required) |
| `BINONE_LIVE_OPENSPEC_STORE` | store id passed to every call (default: `default`) |
| `BINONE_LIVE_OPENSPEC_ALLOW_NEW` | `1` runs the create / update check (`new` on a 1.0.0 endpoint) and, on the newer form, the `status` and frontmatter checks of a change it creates |
| `BINONE_LIVE_OPENSPEC_STATUS_REQUIREMENT` | the id of the requirement of that change; `status` (openspec-mcp 8.0.0) is asked with it. Both must be set for the check (else `NOT RUN`) |
| `BINONE_LIVE_OPENSPEC_STATUS_CHANGE` | a change with a proposal.md; the read-only check asks its `status` and expects `done` for `proposal` (unset: `NOT RUN`) |

Arguments binone sends to the 1.0.0 form (every tool takes `{store, args}`; `args` is what follows the CLI command):

- `list`: `["--json"]` (answer: `{"changes":[{"name":..}],"root":{..}}`; `root` is not used)
- `new`: `[<name>, "--description", "..."]` (after `openspec new change`)

`status` takes `{store, args}` in both forms: `["--change", <name>, "--json"]`
(`OpenSpecRemote::status_of_change`, which takes the store to read in); a positional name fails.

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
- `[storage] db_path`: the SQLite file (steps, waits, intakes, projects, questions, notes, settings, key hashes). Requests are not kept there: they live only in openspec-mcp as requirements. A table of requests, of their content store or of user actions left by an earlier version is not read, written or removed.
- `[keys] allowed_ranges`: source IP ranges (CIDR) that may obtain a key. Empty = nobody.
- `[http] allowed_origins`: Origins accepted when an Origin header is sent.
- `[http] allowed_hosts`: `Host` header values accepted on `POST /key` **only** (default: `localhost`,
  `127.0.0.1`, `::1`, so `Host: [::1]:47610` is accepted; a bare IPv6 entry is read as if bracketed; an
  empty list also means loopback only). It guards the keyless entry against DNS rebinding. It does not apply to `/graphql` and `/mcp`. A client that fetches its key by name or
  address needs that value here, e.g.
  `allowed_hosts = ["localhost", "127.0.0.1", "::1", "binone.example.test:47610", "192.0.2.10:47610"]`.
- `[scheduler] interval_secs`: periodic processing interval.
- `[openspec] endpoint, connect_timeout_ms, call_timeout_ms, store`: connection to the stand-alone
  openspec-mcp (see "openspec-mcp connection" above). No `endpoint` = not connected; saving, listing and making a todo fail with `EXTERNAL_UNAVAILABLE` (`reason` `not_connected`).

HTTP interface (no TLS in this build):

- `POST /key` (no body): 200 `{"key": "..."}` only from a source IP in `[keys] allowed_ranges` and
  with a `Host` in `[http] allowed_hosts`; otherwise 403 with a reason in the body. The socket peer
  address is used (never `X-Forwarded-For`). A request without a `Host` header is not refused on that ground.
- Everything else needs `Authorization: Bearer <key>` (401 otherwise, whatever the source). With a
  valid key, `/graphql` and `/mcp` are served from any source address and for any `Host`, so a client
  on another network (VPN, Tailscale, ...) can use them; the server still listens on the configured
  `[server] addr, port`:
  - `POST /graphql` and `/mcp` (Streamable HTTP MCP) give the same operations; MCP uses snake_case tool
    names and JSON in the answer, GraphQL camelCase fields. A request without an `Origin` header is
    accepted; one with an `Origin` must be allowed.

| Operation | GraphQL | MCP tool |
|---|---|---|
| server version, where content is kept | `serverInfo { version contentBackend contentSupported contentMissingTools contentDetail }` | `server_info` |
| save a new / edited draft | `saveDraft(input)` | `save_draft` |
| dry run: may this draft become a todo? | `checkSubmitRequest(id, version)` | `check_submit_request` |
| draft -> todo | `submitRequest(id, version, change)` | `submit_request` |
| several drafts -> todos, all or none | `submitRequests(items)` | `submit_requests` |
| list for the board | `requests(filter)` | `list_requests` |
| one request | `request(id)`, `requestDetail(id)` | `get_request` |
| artifact, conversation | `artifact`, `conversation`, `registerConversation` | `get_artifact`, `conversation_link` |
| approval, question | `decideApproval`, `answerQuestion` | `decide_approval`, `answer_question` |
| projects, notifications, memory relay | `projects`, `createProject`, `notifications` | `list_projects`, `create_project`, `list_notifications`, `relay_memory` |
| settings, agent MCP config | `settings`, `updateSettings`, `agentMcpConfig` | (GraphQL only) |

`artifact` / `get_artifact` return the proposal of the request's change, read with `show` in the request's store:
`{artifact_ref, content}`, where `content` is the document after its frontmatter block, unchanged (the whole document
when it has no block or the opening `---` is never closed). There is no approval and no version in it (the approval is
in `requestDetail` / `get_request`). Any artifact but `proposal` is refused as an input error, and a request with no
change gets `not_found`; nothing is sent to openspec-mcp in either case. A document that cannot be read is an error,
never an empty text.

### The artifacts of a request's change (`requestDetail` / `get_request`)

The detail of a request (`requestDetail` and `get_request` only; `request`, `requests` and the saves do not read
it) carries `artifacts`, the artifacts of the request's change as openspec-mcp's `status` reports them. In this
build it holds the proposal only (one element at most). Each element:

- `name`: the artifact's name in openspec-mcp (`proposal`).
- `status`: openspec-mcp's word as it is (`done`, `ready`, `blocked`, or a word binone does not know).
- `present`: `true` only when `status` is `done`. `done` means the file is there; it means neither that the work
  is complete nor that it is approved. Any other word means the file is not there yet.
- `approval`: `{"state": "approved", "approved_at": "YYYY-MM-DD"}` or `{"state": "none"}` (no `approved_at`).

`status` is called once per answer, in the request's store (the store of the requirement). `show` is
called once, in the same store, only when the proposal is `done`, to read the approval; the text read is not put
in the answer.

The approval is read from the frontmatter of `proposal.md` (the first line `---` to the next line `---`, read as
YAML). The item names below are a proposal the user has not settled yet; they are kept in one place,
`src/frontmatter.rs` (`APPROVAL_KEY`, `APPROVED_WORD`, `APPROVED_AT_KEY`), and when they are settled that file and
this description are what changes.

| frontmatter | `approval.state` | `approval.approved_at` |
|---|---|---|
| `approval: approved` and `approved_at: YYYY-MM-DD` (a day that exists) | `approved` | the day as written |
| anything else: only one of the two, neither, no frontmatter, a frontmatter or a value that cannot be read, or `show` failed | `none` | (absent) |

With `none` the proposal stays `present: true` and no row is put in `missing_sources`.

When the presence cannot be read the answer still succeeds, `artifacts` is empty and `missing_sources` gets one
row of the artifact: `item` is `artifact` (the generic mark for an artifact row) and `artifact` names which
(`proposal`). Rows of other items have no `artifact`. The reasons used are `unavailable` and `unreadable`
(openspec-mcp answered, but it could not be read):

| case | `artifacts` | row in `missing_sources` |
|---|---|---|
| the request has no change | empty | none |
| `status` read, proposal `done` | proposal, `done`, present, approval (`approved` or `none`) | none |
| `status` read, proposal not `done` | proposal, the word, not present, approval `none` | none |
| `status` read, no proposal in it | empty | none |
| the requirement list cannot be read (the change is not known) | empty | `unavailable`; detail: the requirement list could not be read, so the change is not known |
| the list was read but the request is not in it | empty | `unreadable`; detail: the request is not in the requirement list |
| openspec-mcp not reached, not connected, or no answer in time | empty | `unavailable`; detail: the error |
| openspec-mcp lacks `status` or an input it needs (nothing is sent) | empty | `unreadable`; detail: what is lacking |
| openspec-mcp refused `status` (a change it does not have, too) | empty | `unreadable`; detail: openspec-mcp's text as it is |
| the answer of `status` cannot be read | empty | `unreadable`; detail: that the answer could not be read |

The change list is not read when `status` is refused.

### Where the content of a request is kept

The title, body, state and change of a request are its *content*. Where they are kept follows the settings:

- Always as a requirement of openspec-mcp (`serverInfo.contentBackend = "requirement"`).
- No `[openspec] endpoint`: `contentSupported = false`, and saving fails with `EXTERNAL_UNAVAILABLE` (`reason` `not_connected`).
- `endpoint` set and openspec-mcp offers `create`, `update` and a `list` that takes `artifact`
  (`contentBackend = "requirement"`, `contentSupported = true`): a request is a requirement of openspec-mcp
  and its id is the requirement's id (UUID).
- `endpoint` set but openspec-mcp lacks one of those (the 1.0.0 form, say): `contentSupported = false`,
  `contentMissingTools` names what is missing, and saving fails with `EXTERNAL_UNAVAILABLE` (`reason`
  `unsupported_by_openspec_mcp`, `missing`). Nothing is saved elsewhere.

For a requirement (the rules are in `src/content.rs`; they are provisional until the design decisions D-6, D-12,
D-13 and D-14 are made):

- The store id is the request's project name; a draft with no project uses `[openspec] store` (default `default`).
  A request keeps the store it was created in. The list looks in the registered projects' stores, then the default store.
- Project, kind, tags, protocol are in the frontmatter of the requirement body; the lane follows its `steps`; the version is its update time. binone keeps no table of requests and records no creation time (`createdMs` is gone).
  openspec-mcp's `status` is `draft` while the request is a draft and `open` from todo on.
- `saveDraft` creates with `status: draft`. On an edit only the given items are sent: omit `title` / `body` when
  they did not change (binone cannot read a saved body and keeps no copy; a blank title is never sent). An edit of
  managed fields only does not call openspec-mcp. The answer of a save carries what was sent for the title and body;
  an item that was not sent is what `request` reads (a save of `body` alone answers the stored title and change, read
  with `list`). If `list` cannot be read the save still succeeds and the answer, like `request`, has an empty title
  and no change. When openspec-mcp's `show` takes `id` (2.1.0), the answer of `saveDraft`, `submitRequest` and
  `submitRequests` is what `request` answers right after (the body as read, `bodyMissing` the same).
  Changes made to a requirement by other tools are not detected.
- A lost answer of `create` / `update` is `EXTERNAL_OUTCOME_UNKNOWN` (no request is made, nothing is resent); the
  error carries `attempted`, the content that was to be sent.
- Making a todo sets `steps: open` and the lane `todo`. The optional `change` name (per item in
  `submitRequests`) creates and links the change to the existing requirement first, using its protocol
  as the schema. An existing link with that name is reused; a different name is refused. All drafts
  and names are checked before the first change is created. If a later step fails, created links
  remain in openspec-mcp; they are not deleted with their requirements. Without a name, an existing
  link is left unchanged. `submitRequests` then sends every `update`, and
  nothing else is written; if one fails, the ones done (and the failed one if its outcome is unknown)
  are updated back to `draft`, the answer is `ok: false` with per item codes `rolled_back`, `content_update_failed`,
  `rollback_failed`, `not_attempted`, and `unreverted` lists the ids that stayed `open` in openspec-mcp.
- `requests` reads openspec-mcp's `list` (id, title, steps, change, updatedAt) and the frontmatter. A requirement
  only openspec-mcp has gets lane `draft` (status `draft`) or `todo` (any other), empty managed fields and version 0.
- `request` returns title, change, managed fields and lane. The body is read with openspec-mcp's `show`
  (artifact `requirement`). If the peer's `show` takes `id` (told by its input schema, not by a version; 2.1.0), the
  body is read by `id`: any requirement, one with no change too, and `change` is not sent. If `show` has no `id`
  (2.0.0), it is read by the requirement's change, so a requirement with no change cannot be read. If `show` is not
  offered (1.0.0) nothing is sent. The body is returned as `show` has it: binone neither trims nor adds anything
  (openspec-mcp keeps a newline at the end of a created body, so a body comes back with one more `\n` than was sent).
  When it cannot be read, `body` is `null`, `bodyMissing` is `true`, `bodyMissingReason` says why, and
  `requestDetail.missing_sources` has an entry with `item: "body"` and the same `reason`: `change_not_set` (the
  peer reads by change only and no change is written; never given by a peer that reads by `id`), `show_unsupported`
  (the peer offers no `show`), `not_found` (`show` did not return it), `unavailable` (no answer). An empty body is
  never returned for it. The scheduler does not hand such a request to bantou. `requests` never calls `show`.

The library crate `binone` holds the storage, progression rules, service layer,
scheduler, the `api` module and the external boundaries. bantou and memory are not
connected in this build and report that explicitly.
