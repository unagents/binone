//! SQLite storage (one file). All state needed to resume after a restart
//! lives here: steps, waits, intakes, projects, questions, notes, settings, keys.
//! Requests live only in openspec-mcp. The old tables of requests, of their
//! content store and of user actions are neither created, read nor written;
//! one that exists in a database is left as it is.
//!
//! Methods are synchronous and short; the connection is guarded by a mutex.

use crate::error::{CoreError, Result};
use crate::keys::{ApiKey, KeyHash};
use crate::model::*;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::Path;
use std::sync::Mutex;

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS steps(
  request_id TEXT NOT NULL, key TEXT NOT NULL, position INTEGER NOT NULL,
  artifact TEXT, completion TEXT, status TEXT NOT NULL, PRIMARY KEY(request_id, key));
CREATE TABLE IF NOT EXISTS waits(
  id INTEGER PRIMARY KEY AUTOINCREMENT, request_id TEXT NOT NULL, step TEXT NOT NULL,
  run_no INTEGER NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL, note TEXT, created_ms INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS waits_request ON waits(request_id);
CREATE TABLE IF NOT EXISTS intakes(
  request_id TEXT NOT NULL, step TEXT NOT NULL, run_no INTEGER NOT NULL, state TEXT NOT NULL,
  detail TEXT, updated_ms INTEGER NOT NULL, PRIMARY KEY(request_id, step, run_no));
CREATE TABLE IF NOT EXISTS projects(name TEXT PRIMARY KEY, created_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS questions(
  id TEXT PRIMARY KEY, request_id TEXT NOT NULL, step TEXT NOT NULL, text TEXT NOT NULL,
  choices TEXT NOT NULL, answer TEXT, created_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS notifications(
  id INTEGER PRIMARY KEY AUTOINCREMENT, source_session TEXT, summary TEXT NOT NULL,
  request_id TEXT, question_id TEXT, at_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS api_keys(hash TEXT PRIMARY KEY, created_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS external_notes(
  request_id TEXT NOT NULL, service TEXT NOT NULL, kind TEXT NOT NULL, detail TEXT NOT NULL,
  first_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL, checks INTEGER NOT NULL,
  PRIMARY KEY(request_id, service, kind));
"#;

pub struct Store {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store")
    }
}

fn wait_from_row(r: &Row<'_>) -> rusqlite::Result<Wait> {
    let kind: String = r.get("kind")?;
    let state: String = r.get("state")?;
    let conv = |e: String| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
    };
    Ok(Wait {
        id: r.get("id")?,
        request_id: RequestId(r.get("request_id")?),
        step: r.get("step")?,
        run_no: r.get::<_, i64>("run_no")? as u32,
        kind: serde_json::from_str(&kind).map_err(|e| conv(e.to_string()))?,
        state: WaitState::parse(&state).ok_or_else(|| conv(format!("bad wait state {state}")))?,
        note: r.get("note")?,
        created_ms: r.get("created_ms")?,
    })
}

fn intake_from_row(r: &Row<'_>) -> rusqlite::Result<Intake> {
    let state: String = r.get("state")?;
    Ok(Intake {
        request_id: RequestId(r.get("request_id")?),
        step: r.get("step")?,
        run_no: r.get::<_, i64>("run_no")? as u32,
        state: IntakeState::parse(&state).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                format!("bad intake state {state}").into(),
            )
        })?,
        detail: r.get("detail")?,
        updated_ms: r.get("updated_ms")?,
    })
}

fn question_from_row(r: &Row<'_>) -> rusqlite::Result<Question> {
    let choices: String = r.get("choices")?;
    Ok(Question {
        id: QuestionId(r.get("id")?),
        request_id: RequestId(r.get("request_id")?),
        step: r.get("step")?,
        text: r.get("text")?,
        choices: serde_json::from_str(&choices).unwrap_or_default(),
        answer: r.get("answer")?,
        created_ms: r.get("created_ms")?,
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .or_else(|_| conn.execute_batch("PRAGMA synchronous=NORMAL;"))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > SCHEMA_VERSION {
            return Err(CoreError::Internal(format!(
                "database schema version {v} is newer than supported {SCHEMA_VERSION}"
            )));
        }
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- steps ----------------------------------------------------------

    pub fn replace_steps(&self, request: &RequestId, steps: &[Step]) -> Result<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM steps WHERE request_id=?1", [&request.0])?;
        for s in steps {
            tx.execute(
                "INSERT INTO steps(request_id,key,position,artifact,completion,status) VALUES(?1,?2,?3,?4,?5,?6)",
                params![request.0, s.key, s.position, s.artifact, s.completion, s.status.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn steps(&self, request: &RequestId) -> Result<Vec<Step>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT key,position,artifact,completion,status FROM steps WHERE request_id=?1 ORDER BY position",
        )?;
        let rows = st.query_map([&request.0], |r| {
            let status: String = r.get(4)?;
            Ok(Step {
                request_id: request.clone(),
                key: r.get(0)?,
                position: r.get(1)?,
                artifact: r.get(2)?,
                completion: r.get(3)?,
                status: StepStatus::parse(&status).unwrap_or(StepStatus::Pending),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- waits ----------------------------------------------------------

    pub fn insert_wait(
        &self,
        request: &RequestId,
        step: &str,
        run_no: u32,
        kind: &WaitKind,
        now: i64,
    ) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO waits(request_id,step,run_no,kind,state,note,created_ms) VALUES(?1,?2,?3,?4,'open',NULL,?5)",
            params![request.0, step, run_no as i64, serde_json::to_string(kind)?, now],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn waits(&self, request: &RequestId) -> Result<Vec<Wait>> {
        let c = self.c();
        let mut st = c.prepare("SELECT * FROM waits WHERE request_id=?1 ORDER BY id")?;
        let rows = st.query_map([&request.0], wait_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Move a wait from `Open` to `to` exactly once (compare-and-swap).
    /// Returns false when the
    /// wait was not open any more (already decided by another entry point).
    pub fn resolve_wait(&self, wait_id: i64, to: WaitState, note: Option<&str>) -> Result<bool> {
        let n = self.c().execute(
            "UPDATE waits SET state=?2, note=?3 WHERE id=?1 AND state='open'",
            params![wait_id, to.as_str(), note],
        )?;
        Ok(n == 1)
    }

    /// Mark a non-open wait (e.g. a handled revision request) as satisfied.
    pub fn set_wait_state(&self, wait_id: i64, to: WaitState) -> Result<()> {
        self.c().execute(
            "UPDATE waits SET state=?2 WHERE id=?1",
            params![wait_id, to.as_str()],
        )?;
        Ok(())
    }

    // ---- intakes --------------------------------------------------------

    /// Claim (request, step, run). Returns false when someone already holds it.
    pub fn claim_intake(
        &self,
        request: &RequestId,
        step: &str,
        run_no: u32,
        now: i64,
    ) -> Result<bool> {
        let n = self.c().execute(
            "INSERT OR IGNORE INTO intakes(request_id,step,run_no,state,detail,updated_ms) VALUES(?1,?2,?3,'claimed',NULL,?4)",
            params![request.0, step, run_no as i64, now],
        )?;
        Ok(n == 1)
    }

    pub fn set_intake_state(
        &self,
        request: &RequestId,
        step: &str,
        run_no: u32,
        state: IntakeState,
        detail: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.c().execute(
            "UPDATE intakes SET state=?4, detail=?5, updated_ms=?6 WHERE request_id=?1 AND step=?2 AND run_no=?3",
            params![request.0, step, run_no as i64, state.as_str(), detail, now],
        )?;
        Ok(())
    }

    /// Drop a claim that is known NOT to have been sent (state must be `claimed`).
    pub fn release_claim(&self, request: &RequestId, step: &str, run_no: u32) -> Result<()> {
        self.c().execute(
            "DELETE FROM intakes WHERE request_id=?1 AND step=?2 AND run_no=?3 AND state='claimed'",
            params![request.0, step, run_no as i64],
        )?;
        Ok(())
    }

    /// Startup recovery: an intake still `claimed` means the process went down
    /// after the claim and before the outcome was recorded, so the work may or
    /// may not have been sent. Turn each into `unknown` (held; never resent
    /// automatically) and note it once per request. Returns how many changed.
    pub fn recover_claimed_intakes(&self, now: i64) -> Result<usize> {
        const DETAIL: &str = "interrupted before the outcome was recorded";
        // one transaction: a crash cannot leave an intake turned to `unknown` without its note
        let mut c = self.c();
        let tx = c.transaction()?;
        let rows: Vec<(String, String, i64)> = {
            let mut st =
                tx.prepare("SELECT request_id,step,run_no FROM intakes WHERE state='claimed'")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (rid, step, run_no) in &rows {
            tx.execute(
                "UPDATE intakes SET state='unknown', detail=?4, updated_ms=?5 WHERE request_id=?1 AND step=?2 AND run_no=?3 AND state='claimed'",
                params![rid, step, run_no, DETAIL, now],
            )?;
            upsert_external_note(&tx, rid, "bantou", "outcome_unknown", DETAIL, now)?;
        }
        tx.commit()?;
        Ok(rows.len())
    }

    pub fn intakes(&self, request: &RequestId) -> Result<Vec<Intake>> {
        let c = self.c();
        let mut st =
            c.prepare("SELECT * FROM intakes WHERE request_id=?1 ORDER BY step, run_no")?;
        let rows = st.query_map([&request.0], intake_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- projects -------------------------------------------------------

    /// Returns true when newly created.
    pub fn add_project(&self, name: &str, now: i64) -> Result<bool> {
        let n = self.c().execute(
            "INSERT OR IGNORE INTO projects(name,created_ms) VALUES(?1,?2)",
            params![name, now],
        )?;
        Ok(n == 1)
    }

    pub fn projects(&self) -> Result<Vec<String>> {
        let c = self.c();
        let mut st = c.prepare("SELECT name FROM projects ORDER BY name")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- questions / notifications -------------------------------------

    pub fn insert_question(&self, q: &Question) -> Result<()> {
        self.c().execute(
            "INSERT INTO questions(id,request_id,step,text,choices,answer,created_ms) VALUES(?1,?2,?3,?4,?5,NULL,?6)",
            params![q.id.0, q.request_id.0, q.step, q.text, serde_json::to_string(&q.choices)?, q.created_ms],
        )?;
        Ok(())
    }

    pub fn get_question(&self, id: &QuestionId) -> Result<Option<Question>> {
        Ok(self
            .c()
            .query_row(
                "SELECT * FROM questions WHERE id=?1",
                [&id.0],
                question_from_row,
            )
            .optional()?)
    }

    /// Mark answered once. Returns false when it was already answered.
    pub fn mark_answered(&self, id: &QuestionId, answer: &str) -> Result<bool> {
        let n = self.c().execute(
            "UPDATE questions SET answer=?2 WHERE id=?1 AND answer IS NULL",
            params![id.0, answer],
        )?;
        Ok(n == 1)
    }

    pub fn add_notification(
        &self,
        source: Option<&str>,
        summary: &str,
        request: Option<&RequestId>,
        question: Option<&QuestionId>,
        now: i64,
    ) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO notifications(source_session,summary,request_id,question_id,at_ms) VALUES(?1,?2,?3,?4,?5)",
            params![source, summary, request.map(|r| &r.0), question.map(|q| &q.0), now],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn notifications(&self, limit: u32) -> Result<Vec<Notification>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id,source_session,summary,request_id,question_id,at_ms FROM notifications ORDER BY at_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            Ok(Notification {
                id: r.get(0)?,
                source_session: r.get(1)?,
                summary: r.get(2)?,
                request_id: r.get::<_, Option<String>>(3)?.map(RequestId),
                question_id: r.get::<_, Option<String>>(4)?.map(QuestionId),
                at_ms: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- settings -------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .c()
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.c().execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- keys (hashes only) --------------------------------------------

    pub fn add_key(&self, key: &ApiKey, now: i64) -> Result<()> {
        self.c().execute(
            "INSERT OR IGNORE INTO api_keys(hash,created_ms) VALUES(?1,?2)",
            params![key.hash().as_str(), now],
        )?;
        Ok(())
    }

    pub fn key_is_valid(&self, key: &ApiKey) -> Result<bool> {
        let h: KeyHash = key.hash();
        let n: i64 = self.c().query_row(
            "SELECT COUNT(*) FROM api_keys WHERE hash=?1",
            [h.as_str()],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn revoke_all_keys(&self) -> Result<usize> {
        Ok(self.c().execute("DELETE FROM api_keys", [])?)
    }

    // ---- external notes -------------------------------------------------

    /// Record (once per request/service/kind) that an external service could
    /// not be used. Repeated calls only bump `last_ms` and `checks` on the
    /// same row. Returns true when the note is new.
    pub fn note_external(
        &self,
        request: &RequestId,
        service: &str,
        kind: &str,
        detail: &str,
        now: i64,
    ) -> Result<bool> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let new = upsert_external_note(&tx, &request.0, service, kind, detail, now)?;
        tx.commit()?;
        Ok(new)
    }

    pub fn clear_external_note(
        &self,
        request: &RequestId,
        service: &str,
        kind: &str,
    ) -> Result<()> {
        self.c().execute(
            "DELETE FROM external_notes WHERE request_id=?1 AND service=?2 AND kind=?3",
            params![request.0, service, kind],
        )?;
        Ok(())
    }

    pub fn external_notes(&self, request: &RequestId) -> Result<Vec<ExternalNote>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT request_id,service,kind,detail,first_ms,last_ms,checks FROM external_notes WHERE request_id=?1 ORDER BY service, kind",
        )?;
        let rows = st.query_map([&request.0], |r| {
            Ok(ExternalNote {
                request_id: RequestId(r.get(0)?),
                service: r.get(1)?,
                kind: r.get(2)?,
                detail: r.get(3)?,
                first_ms: r.get(4)?,
                last_ms: r.get(5)?,
                checks: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// Insert the note, or count one more check of it. True when it is new.
fn upsert_external_note(
    c: &Connection,
    request: &str,
    service: &str,
    kind: &str,
    detail: &str,
    now: i64,
) -> Result<bool> {
    let n = c.execute(
        "INSERT OR IGNORE INTO external_notes(request_id,service,kind,detail,first_ms,last_ms,checks) VALUES(?1,?2,?3,?4,?5,?5,1)",
        params![request, service, kind, detail, now],
    )?;
    if n == 0 {
        c.execute(
            "UPDATE external_notes SET last_ms=?4, checks=checks+1, detail=?5 WHERE request_id=?1 AND service=?2 AND kind=?3",
            params![request, service, kind, now, detail],
        )?;
    }
    Ok(n == 1)
}
