mod common;

use common::baseline;
use guild_relay::config::Config;
use guild_relay::inbox::{Decision, Notice};
use guild_relay::message::{Change, Edit, Observation};
use guild_relay::storage::{Binding, Error, Store};

const TEST_KEY: [u8; 32] = [42; 32];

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
    let directory = tempfile::tempdir().unwrap();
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
fn plaintext_databases_are_never_converted_or_overwritten() {
    let directory = tempfile::tempdir().unwrap();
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
    let directory = tempfile::tempdir().unwrap();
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
    let dir = tempfile::tempdir().unwrap();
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
    assert!(!first.acknowledge(&target, baseline().key, 1).unwrap());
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
    assert!(first.acknowledge(&target, baseline().key, 2).unwrap());
    assert!(second.pending(&target, 1).unwrap().is_empty());
}

#[test]
fn unsolicited_edits_do_not_allocate_rows_and_bulk_deletion_is_durable() {
    let directory = tempfile::tempdir().unwrap();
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
