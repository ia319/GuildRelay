mod common;

use common::baseline;
use guild_relay::config::Config;
use guild_relay::inbox::{Decision, Notice};
use guild_relay::message::{Change, Edit, Observation};
use guild_relay::storage::{Binding, Error, Store};

const TEST_KEY: [u8; 32] = [42; 32];

fn database_dir() -> tempfile::TempDir {
    // SQLCipher rejects symlinks in any path component, including /var on macOS.
    let root = std::env::temp_dir().canonicalize().unwrap();
    tempfile::tempdir_in(root).unwrap()
}

#[cfg(unix)]
#[test]
fn database_paths_cannot_traverse_a_symlink() {
    let dir = database_dir();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
    assert!(matches!(
        Store::open(&alias.join("state.db"), &TEST_KEY),
        Err(Error::Database(rusqlite::Error::SqliteFailure(code, _)))
            if code.extended_code == rusqlite::ffi::SQLITE_CANTOPEN_SYMLINK
    ));
    assert!(!dir.path().join("state.db").exists());
}

fn binding(host: &str) -> Binding<'_> {
    let key = baseline().key;
    Binding {
        host,
        conversation: "analysis",
        subscription: "channel",
        bot_id: key.bot_id,
        guild_id: key.guild_id,
        channel_id: key.channel_id,
    }
}

#[test]
fn encrypted_state_survives_restart_and_rejects_wrong_keys() {
    let directory = database_dir();
    let path = directory.path().join("inbox.db");
    let target = binding("one");
    let config = Config::parse("version=1").unwrap();
    {
        let mut store = Store::open(&path, &TEST_KEY).unwrap();
        assert_eq!(
            store.ingest([(&target, &config, baseline())]).unwrap(),
            [Decision::Pending]
        );
    }
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.starts_with(b"SQLite format 3"));
    assert!(
        !bytes
            .windows(b"Deployment delayed".len())
            .any(|s| s == b"Deployment delayed")
    );
    assert!(Store::open(&path, &[24; 32]).is_err());
    let mut store = Store::open(&path, &TEST_KEY).unwrap();
    let entries = store.pending(&target, 10).unwrap();
    assert_eq!(entries[0].message().unwrap().content, "Deployment delayed");
    assert_eq!(entries, store.pending(&target, 10).unwrap());
    assert!(store.acknowledge(&target, baseline().key, 1).unwrap());
    assert!(store.pending(&target, 10).unwrap().is_empty());
}

#[test]
fn reopening_an_old_inbox_keeps_confirmed_revisions_and_pending_messages() {
    let dir = database_dir();
    let path = dir.path().join("inbox.db");
    let config = Config::parse("version=1").unwrap();
    let seen = binding("seen");
    let waiting = binding("waiting");
    let mut store = Store::open(&path, &TEST_KEY).unwrap();
    store
        .ingest([
            (&seen, &config, baseline()),
            (&waiting, &config, baseline()),
        ])
        .unwrap();
    assert!(store.acknowledge(&seen, baseline().key, 1).unwrap());
    drop(store);
    {
        use rusqlite::DEFAULT_NAME;
        let db = rusqlite::Connection::open(&path).unwrap();
        db.key(
            DEFAULT_NAME,
            format!("x'{}'", "2a".repeat(32)).as_bytes(),
            false,
        )
        .unwrap();
        db.execute_batch(
            "ALTER TABLE inbox ADD COLUMN expires_at INTEGER NOT NULL DEFAULT 1;
            CREATE INDEX inbox_expiration ON inbox(expires_at); PRAGMA user_version=3;",
        )
        .unwrap();
    }
    let mut store = Store::open(&path, &TEST_KEY).unwrap();
    assert_eq!(store.pending(&waiting, 1).unwrap().len(), 1);
    assert!(store.pending(&seen, 1).unwrap().is_empty());
    let update = Observation {
        position: 2.try_into().unwrap(),
        change: Change::Update(Edit {
            content: Some("Revised".into()),
            ..Default::default()
        }),
        ..baseline()
    };
    store.ingest([(&seen, &config, update)]).unwrap();
    assert_eq!(
        store.pending(&seen, 1).unwrap()[0]
            .pending()
            .unwrap()
            .replaces_revision,
        Some(1)
    );
}

#[test]
fn plaintext_databases_are_never_converted_or_overwritten() {
    let directory = database_dir();
    let path = directory.path().join("plaintext.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE existing (value INTEGER)")
        .unwrap();
    let original = std::fs::read(&path).unwrap();
    assert!(Store::open(&path, &TEST_KEY).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn transactions_isolate_targets_and_reject_cross_channel_events() {
    let directory = database_dir();
    let mut store = Store::open(&directory.path().join("state.db"), &TEST_KEY).unwrap();
    let (a, b) = (binding("one"), binding("two"));
    let config = Config::parse("version=1").unwrap();
    let mut wrong = baseline();
    wrong.key.channel_id = "99".to_owned().try_into().unwrap();
    assert!(matches!(
        store.ingest([(&a, &config, baseline()), (&b, &config, wrong)]),
        Err(Error::Scope)
    ));
    assert!(store.pending(&a, 10).unwrap().is_empty());
    store
        .ingest([(&a, &config, baseline()), (&b, &config, baseline())])
        .unwrap();
    assert!(store.acknowledge(&b, baseline().key, 1).unwrap());
    let deletion = Observation {
        position: 2.try_into().unwrap(),
        change: Change::Delete,
        ..baseline()
    };
    assert_eq!(
        store
            .ingest([(&a, &config, deletion.clone()), (&b, &config, deletion)])
            .unwrap(),
        [Decision::Cancel, Decision::Pending]
    );
    assert!(store.pending(&a, 10).unwrap().is_empty());
    let updates = store.pending(&b, 10).unwrap();
    assert!(updates[0].message().is_none());
    assert_eq!(updates[0].pending().unwrap().notice, Notice::Deleted);
    assert_eq!(store.forget(&a).unwrap(), 1);
    assert_eq!(updates, store.pending(&b, 10).unwrap());
}

#[test]
fn a_second_connection_cannot_consume_a_newer_edit_with_an_old_receipt() {
    let dir = database_dir();
    let path = dir.path().join("state.db");
    let mut first = Store::open(&path, &TEST_KEY).unwrap();
    let mut second = Store::open(&path, &TEST_KEY).unwrap();
    let target = binding("one");
    let config = Config::parse("version=1").unwrap();
    first.ingest([(&target, &config, baseline())]).unwrap();
    let changed = Observation {
        position: 2.try_into().unwrap(),
        change: Change::Update(Edit {
            content: Some("Updated".into()),
            ..Edit::default()
        }),
        ..baseline()
    };
    second.ingest([(&target, &config, changed)]).unwrap();
    let queued = first.pending(&target, 10).unwrap();
    assert_eq!(queued.len(), 1);
    let notice = queued[0].pending().unwrap();
    assert!(matches!(notice.notice, Notice::Updated { .. }));
    assert_eq!(notice.revision, 2);
    assert_eq!(notice.replaces_revision, None);
    let message = queued[0].message().unwrap();
    assert_eq!(message.content, "Updated");
    assert_eq!(message.attachments[0].filename, "log.txt");
    assert_eq!(message.mentions.len(), 1);
    assert!(!first.acknowledge(&target, baseline().key, 1).unwrap());
    let remaining = second.pending(&target, 1).unwrap();
    let edit = remaining[0].pending().unwrap();
    assert_eq!(edit.revision, 2);
    assert_eq!(edit.replaces_revision, Some(1));
    assert!(first.acknowledge(&target, baseline().key, 2).unwrap());
    assert!(second.pending(&target, 1).unwrap().is_empty());
}

#[test]
fn a_late_first_receipt_releases_one_bodyless_withdrawal_after_restart() {
    let dir = database_dir();
    let path = dir.path().join("state.db");
    let (a, b) = (binding("one"), binding("two"));
    let config = Config::parse("version=1").unwrap();
    let mut store = Store::open(&path, &TEST_KEY).unwrap();
    store
        .ingest([(&a, &config, baseline()), (&b, &config, baseline())])
        .unwrap();
    let original = store.pending(&a, 1).unwrap().pop().unwrap();
    let revision = original.pending().unwrap().revision;
    let deleted = Observation {
        position: 2.try_into().unwrap(),
        change: Change::Delete,
        ..baseline()
    };
    store
        .ingest([(&a, &config, deleted.clone()), (&b, &config, deleted)])
        .unwrap();
    assert!(store.pending(&a, 1).unwrap().is_empty());
    drop(store);

    let mut store = Store::open(&path, &TEST_KEY).unwrap();
    assert!(!store.acknowledge(&a, original.key(), revision + 1).unwrap());
    assert!(store.acknowledge(&a, original.key(), revision).unwrap());
    assert!(!store.acknowledge(&a, original.key(), revision).unwrap());
    assert!(store.pending(&b, 1).unwrap().is_empty());
    let withdrawals = store.pending(&a, 10).unwrap();
    assert_eq!(withdrawals.len(), 1);
    let pending = withdrawals[0].pending().unwrap();
    assert_eq!(pending.notice, Notice::Deleted);
    assert_eq!(pending.replaces_revision, Some(revision));
    assert!(withdrawals[0].message().is_none());
    assert!(
        store
            .acknowledge(&a, original.key(), pending.revision)
            .unwrap()
    );
    assert!(!store.acknowledge(&a, original.key(), revision).unwrap());
    assert!(store.pending(&a, 1).unwrap().is_empty());
}

#[test]
fn a_first_receipt_survives_intervening_edits_and_requalification() {
    let dir = database_dir();
    let path = dir.path().join("state.db");
    let target = binding("one");
    let config = Config::parse("version=1\n[filter]\ninclude_keywords=['Deployment']").unwrap();
    for requalify in [false, true] {
        let mut store = Store::open(&path, &TEST_KEY).unwrap();
        store.ingest([(&target, &config, baseline())]).unwrap();
        let original = store.pending(&target, 1).unwrap().pop().unwrap();
        let edit = |pos: u64, content: &str| Observation {
            position: pos.try_into().unwrap(),
            change: Change::Update(Edit {
                content: Some(content.to_owned()),
                ..Edit::default()
            }),
            ..baseline()
        };
        let expected = if requalify {
            let snapshot = Observation {
                position: 3.try_into().unwrap(),
                ..baseline()
            };
            store
                .ingest([
                    (&target, &config, edit(2, "hidden")),
                    (&target, &config, snapshot),
                    (&target, &config, edit(4, "excluded again")),
                ])
                .unwrap();
            assert!(!store.acknowledge(&target, original.key(), 2).unwrap());
            Notice::Retracted
        } else {
            let deleted = Observation {
                position: 3.try_into().unwrap(),
                change: Change::Delete,
                ..baseline()
            };
            store
                .ingest([
                    (&target, &config, edit(2, "Deployment started")),
                    (&target, &config, deleted),
                ])
                .unwrap();
            Notice::Deleted
        };
        assert!(store.pending(&target, 10).unwrap().is_empty());
        drop(store);
        let mut reopened = Store::open(&path, &TEST_KEY).unwrap();
        assert!(reopened.acknowledge(&target, original.key(), 1).unwrap());
        let result = reopened.pending(&target, 10).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].pending().unwrap().notice, expected);
        assert_eq!(result[0].pending().unwrap().replaces_revision, Some(1));
        assert!(result[0].message().is_none());
        assert!(!reopened.acknowledge(&target, original.key(), 1).unwrap());
        reopened.forget(&target).unwrap();
    }
}

#[test]
fn unsolicited_edits_do_not_allocate_rows_and_bulk_deletion_is_durable() {
    let directory = database_dir();
    let path = directory.path().join("state.db");
    let target = binding("one");
    let config = Config::parse("version=1").unwrap();
    let mut store = Store::open(&path, &TEST_KEY).unwrap();
    let unseen = Observation {
        change: Change::Update(Edit::default()),
        ..baseline()
    };
    assert_eq!(
        store.ingest([(&target, &config, unseen)]).unwrap(),
        [Decision::Ignore]
    );
    assert_eq!(store.forget(&target).unwrap(), 0);

    let mut other = baseline();
    other.key.message_id = "99".to_string().try_into().unwrap();
    store
        .ingest([
            (&target, &config, baseline()),
            (&target, &config, other.clone()),
        ])
        .unwrap();
    assert_eq!(store.pending(&target, 1).unwrap().len(), 1);
    let ids = [baseline(), other];
    let deletions = ids.iter().cloned().map(|mut event| {
        event.change = Change::Delete;
        event.position = 2.try_into().unwrap();
        (&target, &config, event)
    });
    assert_eq!(store.ingest(deletions).unwrap(), [Decision::Cancel; 2]);
    drop(store);

    let mut reopened = Store::open(&path, &TEST_KEY).unwrap();
    assert_eq!(
        reopened
            .ingest(ids.map(|event| (&target, &config, event)))
            .unwrap(),
        [Decision::Ignore; 2]
    );
    assert!(reopened.pending(&target, 10).unwrap().is_empty());
}
