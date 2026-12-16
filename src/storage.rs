//! Durable per-binding message state. The caller owns permission checks and key custody.

use crate::config::Config;
use crate::inbox::{Decision, Entry};
use crate::message::{Change, Id, MessageKey, Observation};
use rusqlite::{
    Connection, DEFAULT_NAME, OpenFlags, OptionalExtension, TransactionBehavior, params,
};
use serde::Serialize;
use std::{fmt::Write, path::Path};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("subscription changed during ingestion")]
    StaleBinding,
    #[error("encrypted database operation failed")]
    Database(#[from] rusqlite::Error),
    #[error("invalid stored message")]
    Record(#[from] serde_json::Error),
    #[error("expected a SQLCipher database using the supported GuildRelay schema")]
    Incompatible,
    #[error("invalid subscription configuration")]
    Config(#[from] std::io::Error),
    #[error("missing target identity or source outside the binding")]
    Scope,
}

/// A trusted, resolved binding for an exact Discord channel, including a thread.
/// Use a distinct host identity per user and host instance.
#[derive(Debug, Serialize)]
pub struct Binding<'a> {
    pub host: &'a str,
    pub conversation: &'a str,
    pub subscription: &'a str,
    pub bot_id: Id,
    pub guild_id: Id,
    pub channel_id: Id,
}

impl Binding<'_> {
    fn check(&self, key: MessageKey) -> Result<(), Error> {
        if self.host.trim().is_empty()
            || self.conversation.trim().is_empty()
            || self.subscription.trim().is_empty()
            || self.bot_id != key.bot_id
            || self.guild_id != key.guild_id
            || self.channel_id != key.channel_id
        {
            return Err(Error::Scope);
        }
        Ok(())
    }
}

pub struct Store {
    pub(crate) db: Connection,
}

impl Store {
    /// Read the retained revision for a single authorized key without consuming it.
    pub fn lookup(&self, binding: &Binding<'_>, key: MessageKey) -> Result<Option<Entry>, Error> {
        binding.check(key)?;
        load_entry(&self.db, &serde_json::to_string(binding)?, key)
    }
    /// Open a local file with a caller-supplied random 256-bit key. Preserve all
    /// remaining records, including those past a legacy deadline. A wrong key,
    /// plaintext file, or unknown format must fail without replacing existing data.
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self, Error> {
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        // SQLCipher accepts a raw key as a hex blob literal. Bind through its native
        // key API so the key never becomes part of a SQL statement or diagnostic.
        let mut literal = Zeroizing::new(String::with_capacity(67));
        literal.push_str("x'");
        for byte in key {
            write!(literal, "{byte:02x}").expect("writing into a String cannot fail");
        }
        literal.push('\'');
        db.key(DEFAULT_NAME, literal.as_bytes(), false)?;
        drop(literal);
        let cipher: String = db.pragma_query_one(None, "cipher_version")?;
        if cipher.is_empty() {
            return Err(Error::Incompatible);
        }
        db.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA secure_delete = ON;")?;
        // Read an encrypted page before writing anything, including schema metadata.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_one(None, "user_version")?;
        match version {
            0 if tx.query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
                row.get::<_, i64>(0)
            })? == 0 =>
            {
                tx.execute_batch(
                    "CREATE TABLE inbox (
                         binding TEXT NOT NULL,
                         message_id TEXT NOT NULL,
                         state BLOB NOT NULL,
                         pending_since INTEGER,
                         PRIMARY KEY (binding, message_id)
                     ) STRICT;
                     CREATE INDEX inbox_pending ON inbox (binding, pending_since)
                         WHERE pending_since IS NOT NULL;
                     CREATE INDEX inbox_subscription ON inbox(json_extract(binding,'$.subscription'));
                     PRAGMA user_version = 4;",
                )?;
            }
            3 => {
                // Drop the deadline once, keeping pending and acknowledged revisions intact.
                tx.execute_batch(
                    "DROP INDEX inbox_expiration;
                     ALTER TABLE inbox DROP COLUMN expires_at;
                     PRAGMA user_version=4;",
                )?;
            }
            4 => {
                tx.prepare("SELECT binding, message_id, state, pending_since FROM inbox LIMIT 0")?;
            }
            _ => return Err(Error::Incompatible),
        }
        tx.commit()?;
        Ok(Self { db })
    }

    /// Apply a batch of authorized observations in order. Supply one item per target
    /// and per message ID. Any failure rolls back the entire batch, including withdrawals.
    pub fn ingest<'a>(
        &mut self,
        observations: impl IntoIterator<Item = (&'a Binding<'a>, &'a Config, Observation)>,
    ) -> Result<Vec<Decision>, Error> {
        self.ingest_guarded(observations, None)
    }

    pub(crate) fn ingest_guarded<'a>(
        &mut self,
        observations: impl IntoIterator<Item = (&'a Binding<'a>, &'a Config, Observation)>,
        expected: Option<(&str, i64)>,
    ) -> Result<Vec<Decision>, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Check after acquiring the write lock. A pause during a REST lookup must win.
        if let Some((id, version)) = expected
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM bindings WHERE id=?1 AND version=?2)",
                params![id, version],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Err(Error::StaleBinding);
        }
        let mut decisions = Vec::new();
        for (binding, config, observation) in observations {
            let key = observation.key;
            binding.check(key)?;
            config.validate()?;
            let id = serde_json::to_string(binding)?;
            let mut entry = match load_entry(&tx, &id, key)? {
                Some(entry) => entry,
                // An edit alone must not enroll a message from before monitoring started.
                None if matches!(observation.change, Change::Update(_)) => {
                    decisions.push(Decision::Ignore);
                    continue;
                }
                None => Entry::new(key),
            };
            let decision = entry.observe(config, observation);
            // A metadata-only update can advance the source cursor without creating work.
            save_entry(&tx, &id, &entry)?;
            decisions.push(decision);
        }
        tx.commit()?;
        Ok(decisions)
    }

    /// Return pending work without acknowledging it. A repeated read is non-destructive.
    pub fn pending(&self, binding: &Binding<'_>, limit: u32) -> Result<Vec<Entry>, Error> {
        let mut statement = self.db.prepare(
            "SELECT state FROM inbox WHERE binding=?1 AND pending_since IS NOT NULL
             ORDER BY pending_since, rowid LIMIT ?2",
        )?;
        let mut rows = statement.query(params![serde_json::to_string(binding)?, limit])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            let entry: Entry = serde_json::from_slice(&row.get::<_, Vec<u8>>(0)?)?;
            binding.check(entry.key())?;
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Record a confirmed receipt for this target. A late receipt for a cancelled first
    /// delivery queues a withdrawal. False means no pending item was consumed or released.
    pub fn acknowledge(
        &mut self,
        binding: &Binding<'_>,
        key: MessageKey,
        revision: u64,
    ) -> Result<bool, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let handled = Self::acknowledge_in(&tx, binding, key, revision)?;
        tx.commit()?;
        Ok(handled)
    }

    pub(crate) fn acknowledge_in(
        tx: &rusqlite::Transaction<'_>,
        binding: &Binding<'_>,
        key: MessageKey,
        revision: u64,
    ) -> Result<bool, Error> {
        binding.check(key)?;
        let id = serde_json::to_string(binding)?;
        let Some(mut entry) = load_entry(tx, &id, key)? else {
            return Ok(false);
        };
        let previous = entry.pending().and_then(|p| p.replaces_revision);
        let handled = entry.acknowledge(revision);
        // An old receipt can establish the baseline without consuming the pending edit.
        if handled || previous != entry.pending().and_then(|p| p.replaces_revision) {
            save_entry(tx, &id, &entry)?;
        }
        Ok(handled)
    }

    /// Remove all message data for this exact binding after revocation.
    pub fn forget(&mut self, binding: &Binding<'_>) -> Result<usize, Error> {
        Ok(self.db.execute(
            "DELETE FROM inbox WHERE binding=?1",
            [serde_json::to_string(binding)?],
        )?)
    }
}

fn load_entry(db: &Connection, binding: &str, key: MessageKey) -> Result<Option<Entry>, Error> {
    let data: Option<Vec<u8>> = db
        .query_row(
            "SELECT state FROM inbox WHERE binding=?1 AND message_id=?2",
            params![binding, String::from(key.message_id)],
            |r| r.get(0),
        )
        .optional()?;
    let Some(data) = data else { return Ok(None) };
    let entry: Entry = serde_json::from_slice(&data)?;
    if entry.key() != key {
        return Err(Error::Scope);
    }
    Ok(Some(entry))
}

fn save_entry(db: &Connection, binding: &str, entry: &Entry) -> Result<(), Error> {
    let pending_since = entry.pending().map(|p| p.received_at.timestamp_micros());
    db.execute(
        "INSERT INTO inbox (binding, message_id, state, pending_since)
         VALUES (?1,?2,?3,?4) ON CONFLICT(binding,message_id)
         DO UPDATE SET state=excluded.state, pending_since=excluded.pending_since",
        params![
            binding,
            String::from(entry.key().message_id),
            serde_json::to_vec(entry)?,
            pending_since
        ],
    )?;
    Ok(())
}
