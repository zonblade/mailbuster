use rusqlite::{params, Connection};
use std::path::Path;

use crate::services::job::MailJob;

pub struct Stats {
    pub pending: u64,
    pub sent: u64,
    pub failed: u64,
    pub total: u64,
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create db dir: {e}"))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("open db: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY;
             PRAGMA cache_size=-64000;",
        )
        .map_err(|e| format!("set pragmas: {e}"))?;
        Ok(Self { conn })
    }

    pub fn migrate(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS emails (
                    id          INTEGER PRIMARY KEY AUTOINCREMENT,
                    recipient   TEXT NOT NULL,
                    sender      TEXT NOT NULL,
                    subject     TEXT NOT NULL,
                    template    TEXT NOT NULL DEFAULT 'newsletter',
                    body        TEXT,
                    status      TEXT NOT NULL DEFAULT 'pending',
                    attempts    INTEGER NOT NULL DEFAULT 0,
                    last_error  TEXT,
                    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
                    sent_at     TEXT
                );
                CREATE INDEX IF NOT EXISTS idx_emails_status ON emails(status);",
            )
            .map_err(|e| format!("migrate: {e}"))?;
        Ok(())
    }

    pub fn seed(&self, domain: &str, count: u64, sender: &str) -> Result<u64, String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("tx begin: {e}"))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO emails (recipient, sender, subject, template, status)
                     VALUES (?1, ?2, ?3, 'newsletter.html', 'pending')",
                )
                .map_err(|e| format!("prepare seed: {e}"))?;
            for i in 1..=count {
                let recipient = format!("person.{i}@{domain}");
                let subject = format!("Newsletter #{i}");
                stmt.execute(params![recipient, sender, subject])
                    .map_err(|e| format!("seed row {i}: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("tx commit seed: {e}"))?;
        Ok(count)
    }

    pub fn load_pending(&self, max_retries: u8) -> Result<Vec<MailJob>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, recipient, sender, subject, template, body, attempts
                 FROM emails WHERE status = 'pending' AND attempts < ?1
                 ORDER BY id",
            )
            .map_err(|e| format!("prepare load: {e}"))?;
        let rows = stmt
            .query_map(params![max_retries], |row| {
                Ok(MailJob {
                    id: row.get(0)?,
                    to: row.get(1)?,
                    from: row.get(2)?,
                    subject: row.get(3)?,
                    template: row
                        .get::<_, String>(4)
                        .unwrap_or_else(|_| "newsletter.html".into()),
                    vars: Vec::new(),
                    body: row.get(5)?,
                    attempts: row.get::<_, u8>(6).unwrap_or(0),
                })
            })
            .map_err(|e| format!("query load: {e}"))?;

        let mut jobs = Vec::new();
        for row in rows {
            let mut job = row.map_err(|e| format!("row load: {e}"))?;
            let name = job
                .to
                .split('@')
                .next()
                .unwrap_or("user")
                .replace('.', " ");
            let n = job.id.to_string();
            job.vars = vec![("name".into(), name), ("n".into(), n)];
            jobs.push(job);
        }
        Ok(jobs)
    }

    pub fn mark_sent_batch(&self, ids: &[i64]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("tx begin: {e}"))?;
        {
            let mut stmt = tx
                .prepare("UPDATE emails SET status='sent', sent_at=datetime('now') WHERE id=?1")
                .map_err(|e| format!("prepare mark_sent: {e}"))?;
            for id in ids {
                stmt.execute(params![id])
                    .map_err(|e| format!("mark_sent id={id}: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("tx commit mark_sent: {e}"))?;
        Ok(())
    }

    pub fn mark_failed_batch(&self, items: &[(i64, &str)]) -> Result<(), String> {
        if items.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("tx begin: {e}"))?;
        {
            let mut stmt = tx
                .prepare("UPDATE emails SET status='failed', last_error=?2 WHERE id=?1")
                .map_err(|e| format!("prepare mark_failed: {e}"))?;
            for (id, err) in items {
                stmt.execute(params![id, err])
                    .map_err(|e| format!("mark_failed id={id}: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("tx commit mark_failed: {e}"))?;
        Ok(())
    }

    pub fn bump_attempts_batch(&self, ids: &[i64]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("tx begin: {e}"))?;
        {
            let mut stmt = tx
                .prepare("UPDATE emails SET attempts = attempts + 1 WHERE id=?1")
                .map_err(|e| format!("prepare bump: {e}"))?;
            for id in ids {
                stmt.execute(params![id])
                    .map_err(|e| format!("bump id={id}: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("tx commit bump: {e}"))?;
        Ok(())
    }

    pub fn stats(&self) -> Result<Stats, String> {
        let pending: u64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM emails WHERE status='pending'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("stat pending: {e}"))?;
        let sent: u64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM emails WHERE status='sent'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("stat sent: {e}"))?;
        let failed: u64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM emails WHERE status='failed'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("stat failed: {e}"))?;
        let total: u64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM emails", [], |r| r.get(0))
            .map_err(|e| format!("stat total: {e}"))?;
        Ok(Stats {
            pending,
            sent,
            failed,
            total,
        })
    }
}
