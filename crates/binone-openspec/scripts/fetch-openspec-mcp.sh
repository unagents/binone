#!/usr/bin/env bash
# Fetch the pinned openspec-mcp into <dest> and build it. Needs node >= 24 and npm.
# usage: scripts/fetch-openspec-mcp.sh <dest> [<repo-url>]   (repo-url may instead be in $OPENSPEC_MCP_REPO)
# Read-only use of the openspec-mcp repo: clone only.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
dest="${1:?usage: fetch-openspec-mcp.sh <dest>}"
repo="${2:-${OPENSPEC_MCP_REPO:-}}"
[ -n "$repo" ] || { echo "repo url missing: pass it as 2nd argument or set OPENSPEC_MCP_REPO" >&2; exit 2; }
commit="$(sed -n 's/^commit=//p' "$here/openspec-mcp.pin")"
git clone "$repo" "$dest"
git -C "$dest" checkout --detach "$commit"
(cd "$dest" && npm ci && npm run build)
# The marker binone checks before it starts the child.
printf '%s\n' "$commit" > "$dest/.binone-pinned-commit"
