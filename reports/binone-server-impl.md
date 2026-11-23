# binone server: openspec-mcp new-tool layer (implementation report)

## Commits (feat/server)
- 252dea5 Add openspec-mcp requirement/change/create/update calls with tool-list based support check and two mock forms
- dd7fc20 Fix clippy in openspec remote test
- (this report is committed on top of dd7fc20)

## Methods added (`OpenSpecRemote`, src/openspec.rs)
Each returns the answer as one JSON/text item, read into a type.
- `list_requirements(filter)` — `list {store, artifact:"requirement", filter?}` → `{"requirements":[{id,title,status,change,updatedAt}]}` (absent fields stay absent).
- `list_changes(filter)` — `list {store, artifact:"changes", filter?}`.
- `create_requirement` — `create {store, artifact:"requirement", title, body, status?, change?}` → document id.
- `create_artifact` — `create {store, artifact, change, body, capability?}` → document id.
- `create_change` — `change {store, name, description?, goal?, schema?}` → change name.
- `update_requirement` — `update {store, artifact:"requirement", id, status?, change?, title?, body?}`; unset fields are not sent → document id.
- `status_of_change` / `status_of` — `status` with `args` (`--change <name> --json`), in the form of the status task.
- `list_tools` / `check_tools` / `tool_set` — tool list with each tool's input item names (cached per connection).
- `new_change` — old `new`; kept, only usable when the peer offers `new`; documented as deprecated.

## Support check
- Before a new operation is sent, the tool list (with inputSchema items) is read once per connection.
- A missing `create`/`change`/`update` (or missing input) returns `OpenspecError::NotSupported` (kind `unsupported_by_openspec_mcp`, text "openspec-mcp 未対応: …" naming the missing tool); nothing is sent.
- `list` form: input item `artifact` → new form, `args` → old form, neither → new form is tried and a refusal is returned as NotSupported.
- `new` is only used when offered.

## Error classes
- create/change/update/new: no answer after sending (connection lost, timeout) or an unreadable answer → `ExternalOutcomeUnknown`. Failure before sending (cannot connect, tool list unreadable) → `ExternalUnavailable`.
- reads (list/status): `ExternalUnavailable`.
- `isError:true` → `ToolFailed` with the peer's text; never "unknown".

## Tests
- tests/common/mock_openspec.rs: two mock forms — 1.0.0 (list store+args, new, status) and new form (list store+artifact+filter, create, change, update, status; no `new`). The new-form mock validates inputs as in the tools spec (required items, artifact values, filter shape, update of a missing id is an error) and records what it received.
- tests/openspec_remote.rs (23 tests): normal cases of every method; filter match and unknown key → empty list; missing/invalid input → error; update of unknown id → error; cut after sending → outcome unknown; 1.0.0 mock: new operations come back as 未対応 and the mock's receive log shows nothing arrived; new-form mock has no `new` and it is not sent.
- tests/live_openspec.rs: requirement list only if the peer offers the new form; otherwise one line "skipped". Create/update check only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1` (creates one requirement, updates its title, checks it in the list, prints the id). Not run by me (no real connection made).

## Command results (after rebase onto origin/feat/server ce95a93)
- `cargo build --release`: exit 0 (`Finished release profile … in 2m 30s`)
- `cargo test`: exit 0, 80 passed, 0 failed, 3 ignored (live tests). openspec_remote: 23 passed.
- `cargo clippy --all-targets -- -D warnings`: exit 0
- `cargo fmt --check`: exit 0

## Branch state
- status fix (args / answer reading) was not yet on origin/feat/server at push time. This branch already uses the `args` form (`status_args`: `--change <name> --json`); a rebase conflict with that task's change in src/openspec.rs is possible — keep theirs where they differ.
- GraphQL / MCP / SQLite behavior unchanged; no wiring to saveDraft/submitRequest/requests/request.

## Unclear / missing in the spec (to confirm with openspec-mcp)
1. Shape of the answer of create/update/change: "JSON string in one text item" — bare id or a JSON-quoted string? binone accepts both.
2. `list` (changes) result: only "output of `openspec list --json` filtered"; exact fields and whether `filter` applies to a top-level array or an object are not written. filter on a non-string field (e.g. updatedAt number) — compare as text or never match?
3. `filter` with `key` present but `value` not a string: error assumed.
4. `create` for requirement: is `status` validated against a set of values? Not stated (any string accepted).
5. `update` with no changeable item (only store/artifact/id): error or no-op? Not stated.
6. `update` setting `change` to an empty string / clearing a field: no way to clear is described.
7. `create` with a `change` that does not exist for a requirement: allowed (change is only a reference)?
8. Errors: no error codes; only `isError` + text, so binone cannot tell "duplicate name" from other failures.
9. Duplicate-create safety: no idempotency key, so a lost answer cannot be resolved by retry (binone reports outcome unknown and does not resend).
10. `create` for artifact `specs`: capability required; uniqueness of capability per change not stated.
11. The tool list's inputSchema is assumed to name items under `properties`; the 1.0.0 `list` is assumed to name `args`.
12. `status` on the new form: unchanged (`store`, `args`).

## Cleanup
Done after push (clone, target, temp files removed; logs/ and state.json kept) — result in the final report.
