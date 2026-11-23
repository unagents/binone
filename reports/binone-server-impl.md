# binone サーバー実装 報告書

## openspec-mcp の取り込み（worker oscp-impl）

### 取り込みの形
- 場所: `crates/binone-openspec/`（専用の crate。既存 file の変更は README.md への 1 節のみ）。
- binone が、版を固定した openspec-mcp を自分の子プロセスとして起動・停止し、rmcp 3.11.0 の client（Streamable HTTP、`/mcp`）でつなぐ。別に常駐している openspec-mcp の接続先は設定に持たず、つながない。
- 起動: sidecar `openspec-reaper` の下で `node <dest>/bin/openspec-mcp.mjs --data-dir=<dir>`。env は消して、PATH・HOME・TMPDIR・LANG・LC_ALL・TZ と HOST/PORT（＋設定の extra_env）だけ渡す。待受は 127.0.0.1 の空き port。準備完了 = port が受け付け、MCP initialize 成功。
- 起動失敗・異常終了・応答なし: `Unavailable{reason,detail}`（kind `external_unavailable`）。理由は NodeMissing / NodeTooOld / PinMismatch / SpawnFailed / ExitedEarly / NotReady / ConnectFailed / Crashed / Timeout / Starting / ShutDown / CallFailed。記録し、次の呼び出しで 5 秒の間隔を空けて再起動。常時の再起動 loop は無い。
- 停止: shutdown・drop・binone の死（SIGKILL 含む）で sidecar への pipe が閉じ、sidecar が program の process group に SIGTERM、2 秒後 SIGKILL。孫 process も残らない。

### 固定した commit
- openspec-mcp: `c2b42c9189a9512ed1d9a7911472faad1b064041`（`agent-hand/openspec-mcp` HEAD）。node >= 24。
- 正本は `crates/binone-openspec/openspec-mcp.pin`。定数 `PINNED_COMMIT` との一致は test が検査。取得・build は `scripts/fetch-openspec-mcp.sh <dest> <repo-url>`（未実行）。
- 起動前の照合: marker `.binone-pinned-commit`（自己申告）に加え、`<dest>/.git` があれば `git rev-parse HEAD` も照合する。`.git` の無い配置は marker だけ。

### 子プロセス経由で動く操作
`list` / `new`（change 作成）/ `status`。

### 未対応の操作（error 種別 `unsupported_by_openspec_mcp`。子を起動せず、空結果や「手順完了」では返さない）
| 操作 | 不足 |
| --- | --- |
| schema_get（依頼に指定された schema・手順） | 独自 schema 未対応（schema は spec-driven 固定、schema を返すツールが無い） |
| schema_register | 独自 schema を登録する口が無い |
| instruction_get | instruction のツールが無い（MCP ツールは list/new/status のみ） |
| artifact_register | 成果物の登録口が未実装（openspec-mcp の README） |
| artifact_get | 成果物の本文を返すツールが無い |
| version_identify | 版の識別が無い（store の行は mtime のみ） |
| conversation_link_register / get | 依頼と会話識別子の対応を持つツールも保存先も無い |

openspec-mcp には何も足していない（clone のみ。commit・push していない）。

### review 指摘と対処
| 指摘 | 対処 |
| --- | --- |
| M1 call に timeout が無い | `call_timeout`（既定 60 秒）。超えたら `Unavailable{Timeout}`、子を落として Failed にし、後続の呼び出しで再起動。子が呼び出し中に死んだ場合も、transport の再接続待ちを待たず `Crashed` で返す（子の監視を並走）。test: m1、i_crash_mid_call |
| M2 起動中に state の Mutex を保持 | 起動・停止・呼び出しの間は lock を持たない。state に Starting を追加。起動中は status() が `Starting`、他の call と start() は即 `Unavailable{Starting}`、shutdown() も即返り、起動が済んだ物はその時点で止める。test: m2 の 2 件（起動 1.5 秒中に status・別 call・shutdown が詰まらない）。無関係な tokio::spawn の test は削除 |
| M3 孫 process が残る | sidecar `openspec-reaper` を追加。program を別 process group で起動し、binone との pipe の EOF／SIGTERM で group 全体を TERM→KILL、program が先に終わった時も group の残りを KILL。孫を作る mock で shutdown・drop・host の SIGKILL を test。限界（sidecar 自体を外から SIGKILL した場合は leader のみ Linux の PDEATHSIG で落ち、孫は残り得る。Linux 以外は leader も残る。drop は teardown の完了を待たない。Unix のみ）は README に明記 |
| L3 shutdown 後が crash と区別できない | `ShutDown` を追加。test: l3 |
| L4 子の env | `env_clear` ＋許可 list。test: h_child_gets_a_cleared_environment |
| L5 pin の照合 | marker に加え、`.git` があれば `git rev-parse HEAD` で照合。`.git` が無い配置は marker だけ（自己申告）と README に明記 |
| L6 時間依存で flaky な test | crash は mock の `new die` で決定的に起こす。待ちは期限付きの poll（固定 sleep で結果を決めない）。3 回連続で全成功 |
| L7 mock の依存 | mock・harness を `examples/` に移し、axum・serde・rmcp の server 機能は dev-dependencies へ |
| L1 / L2 | 内容の記載が手元に無く、対応できていない。既知の限界（空き port の競合、子の port は loopback で認証なし、子への呼び出しの直列化・上限なし）を README「Known limits」に書いた。指摘の本文が分かれば追加で対処する |

### test 結果
`cargo test`（crates/binone-openspec）: 15 件すべて成功（unit 1、lifecycle 14）。lifecycle は 3 回連続で 14/14 成功。
- (h) 子が起動し list/new/status を呼べる。CLI 失敗は ToolFailed。遅延起動。env が消えている。
- (i) 即終了・待受しない・program 無し・sidecar 無し・本物の起動 command（node 22）で、それぞれ判別できる Unavailable。呼び出し中の死は Crashed、応答なしは Timeout で、どちらも再起動できる。起動中も status() と別 call が詰まらない。
- (j) shutdown・drop・host の SIGKILL の後に、子も孫も残らない。
- 未対応 8 操作が `unsupported_by_openspec_mcp` で返る。
- 終了後に mock・sidecar・孫の process が残っていない事を確認した。

### 本物での確認: **未実施**
作業機は node v22 で openspec-mcp は >= 24。入れ替え・install はしていない。本物の openspec-mcp の起動、list/new/status の実呼び出し、build、`fetch-openspec-mcp.sh` は未実施。test の子は同じ起動規約（HOST/PORT、`/mcp`、ツール名・引数 `{store,args}`）の mock。

### 想定と違った点
- `feat/server` は、前回の push（44566ab）の後に 12ecdf2 へ置き換わっていた。変更の内容は、pin と fetch script から repo URL を外した事と、reports/binone-server-impl.md を branch から外した事。私の意図ではないが、前者は README の「環境固有の情報（host・アドレス）を repo に置かない」に沿うので受け入れた。後者は誤りなので、この file を戻した。
- 他 task（core/api/review）の push は無かった。
- 「draft の保存など他の操作は動き続ける」は、draft 保存の実装がまだ無く、結合 test は書けていない。失敗中も呼び出しが即エラーで返り、起動中も status と別の呼び出しが詰まらない所までを示した。
- 結線（handler からの呼び出し）は未実施。bantou の MCP client とメモリ中継は「未接続」のまま。依頼の保存先 SQLite は触れていない。version bump していない。


## Milestone 1 (complete): key issue, GraphQL entry, draft save / todo / list

Built on the existing core (`Service`, `Store`, `Config`, `ApiKey`) already on `feat/server`; nothing in the core was changed. Added module `binone::api` (`src/api/mod.rs`, `src/api/graphql.rs`) and wired it into `src/main.rs`.

### Behavior
- HTTP (axum), default port 47610 (`DEFAULT_PORT`, overridable via `[server] port`). Run: `binone-server <config.toml>` or `BINONE_CONFIG=<file>`; see `binone.example.toml` (set `[keys] allowed_ranges`).
- `POST /key` (no body): socket peer inside `keys.allowed_ranges` -> 200 `{"key":"..."}`; otherwise 403. `X-Forwarded-For` is never used.
- All other routes: `Authorization: Bearer <key>`; missing or invalid -> 401. No Origin header is required (Origin validation applies to `/mcp`, milestone 2).
- `POST /graphql` (async-graphql 7.2.1): `serverInfo { version }`, `requests(filter)`, `request(id)`, `saveDraft(input)`, `submitRequest(id, version)`.
- Keys are never logged; the store keeps only the hash.

### GraphQL schema (decided minimally; `feat/client-dist` had no schema to match at the time)
- `saveDraft(input: {id?, version?, title, body, project, kind, tags, protocol?, change?})` returns `{id, version, title, body, project, kind, tags, protocol, change, lane, createdMs, updatedMs}`. No id = create; with id, `version` is required and a stale one is `CONFLICT`.
- `submitRequest(id, version)`: draft -> todo.
- `requests(filter: {project, kinds, tags, orderBy})`: returns real `lane`, `currentStep`, `updatedMs`. kinds OR, tags OR, fields AND. orderBy: `UPDATED_DESC` (default), `UPDATED_ASC`, `PROJECT_ASC`, `PROJECT_DESC`.
- Errors carry `extensions.code`: INVALID_INPUT, NOT_FOUND, CONFLICT, EXTERNAL_UNAVAILABLE, EXTERNAL_OUTCOME_UNKNOWN, INTERNAL (internal detail is not returned).
- Lane is a string, not a closed enum.

### Not in milestone 1
`/mcp`, GraphQL operations for settings / projects / approvals / questions / notifications, key revocation, TLS, openspec-mcp wiring.

### Overlap note
Another worker (binone-api) was assigned the same entry points. This milestone was pushed first; that worker should rebase onto it rather than re-implement `src/api/`.
