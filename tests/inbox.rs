mod common;

use common::baseline;
use guild_relay::{
    config::{Config, Mode},
    delivery::render,
    inbox::{Action, Decision, Entry, HostState, Notice},
    message::{Author, Change, Edit, Observation},
};

fn edit(content: &str) -> Observation {
    Observation {
        position: 2.try_into().unwrap(),
        change: Change::Update(Edit {
            content: Some(content.into()),
            ..Edit::default()
        }),
        ..baseline()
    }
}

#[test]
fn deletion_depends_on_each_targets_receipt() {
    let batch = Config::parse("version=1").unwrap();
    let mut pull = batch.clone();
    pull.delivery.mode = Mode::OnDemand;
    let mut waiting = Entry::new(baseline().key);
    waiting.observe(&batch, baseline());
    let mut delivered = waiting.clone();
    let mut unread = Entry::new(baseline().key);
    unread.observe(&pull, baseline());
    assert!(delivered.acknowledge(1));
    let update = edit("Deployment resumed");
    for (entry, rule) in [
        (&mut waiting, &batch),
        (&mut delivered, &batch),
        (&mut unread, &pull),
    ] {
        assert_eq!(entry.observe(rule, update.clone()), Decision::Pending);
    }
    assert_eq!(
        unread.pending().unwrap().action(HostState::EligibleTurn),
        Action::ReadOnDemand
    );
    assert_eq!(
        waiting.pending().unwrap().action(HostState::Blocked),
        Action::Hold
    );
    let delete = Observation {
        position: 3.try_into().unwrap(),
        change: Change::Delete,
        ..baseline()
    };
    assert_eq!(waiting.observe(&batch, delete.clone()), Decision::Cancel);
    assert_eq!(unread.observe(&pull, delete.clone()), Decision::Cancel);
    assert_eq!(delivered.observe(&batch, delete.clone()), Decision::Pending);
    let withdrawal = delivered.pending().unwrap();
    assert_eq!(withdrawal.notice, Notice::Deleted);
    assert_eq!(withdrawal.replaces_revision, Some(1));
    assert_eq!(withdrawal.action(HostState::EligibleTurn), Action::Steer);
    assert!(delivered.message().is_none());
    let event = render(&delivered).unwrap();
    assert_eq!(event["type"], "message.delete");
    assert_eq!(event["message"]["id"], "14");
    assert!(event["message"].get("content").is_none());
    assert!(delivered.acknowledge(3));
    assert_eq!(delivered.observe(&batch, delete), Decision::Ignore);
    assert!(delivered.pending().is_none());
}

#[test]
fn correction_bypasses_batch_but_never_steers_an_unrelated_turn() {
    let config = Config::parse("version=1").unwrap();
    let mut entry = Entry::new(baseline().key);
    entry.observe(&config, baseline());
    assert_eq!(
        entry.pending().unwrap().action(HostState::Idle),
        Action::Batch
    );
    assert_eq!(
        entry.observe(&config, edit("Another time")),
        Decision::Pending
    );
    let correction = entry.pending().unwrap();
    assert_eq!(correction.revision, 2);
    assert_eq!(correction.replaces_revision, None);
    assert_eq!(correction.action(HostState::Idle), Action::Start);
    assert_eq!(correction.action(HostState::UnrelatedTurn), Action::Hold);
    assert_eq!(correction.action(HostState::EligibleTurn), Action::Steer);
    assert!(!entry.acknowledge(1));
    let still_pending = entry.pending().unwrap();
    assert_eq!(still_pending.revision, 2);
    assert_eq!(still_pending.replaces_revision, Some(1));
    let deletion = Observation {
        position: 3.try_into().unwrap(),
        change: Change::Delete,
        ..baseline()
    };
    assert_eq!(entry.observe(&config, deletion), Decision::Pending);
    assert_eq!(entry.pending().unwrap().notice, Notice::Deleted);
    assert_eq!(entry.pending().unwrap().replaces_revision, Some(1));
}

#[test]
fn an_excluded_edit_retracts_without_leaking_the_new_body() {
    let config = Config::parse("version=1\n[filter]\ninclude_keywords=['Deployment']").unwrap();
    let mut entry = Entry::new(baseline().key);
    entry.observe(&config, baseline());
    entry.acknowledge(1);
    assert_eq!(
        entry.observe(&config, edit("restricted content")),
        Decision::Pending
    );
    assert_eq!(entry.pending().unwrap().notice, Notice::Retracted);
    let event = render(&entry).unwrap();
    assert_eq!(event["type"], "subscription.retract");
    assert_eq!(event["message"]["id"], "14");
    assert!(event["message"].get("content").is_none());
    assert!(
        !serde_json::to_string(&entry)
            .unwrap()
            .contains("restricted content")
    );
    let later = Observation {
        position: 3.try_into().unwrap(),
        ..edit("Deployment")
    };
    assert_eq!(entry.observe(&config, later), Decision::NeedSnapshot);
    assert!(entry.acknowledge(2));
    let deletion = Observation {
        position: 4.try_into().unwrap(),
        change: Change::Delete,
        ..baseline()
    };
    assert_eq!(entry.observe(&config, deletion), Decision::Ignore);
}

#[test]
fn late_receipts_respect_on_demand_and_superseding_deletions() {
    let config = Config::parse(
        "version=1\n[delivery]\nmode='on_demand'\n[filter]\ninclude_keywords=['Deployment']",
    )
    .unwrap();
    let mut entry = Entry::new(baseline().key);
    entry.observe(&config, baseline());
    assert_eq!(entry.observe(&config, edit("Filtered")), Decision::Cancel);
    assert!(entry.pending().is_none());
    let mut before_delete = entry.clone();
    assert!(before_delete.acknowledge(1));
    assert_eq!(before_delete.pending().unwrap().notice, Notice::Retracted);
    let deleted = Observation {
        position: 3.try_into().unwrap(),
        change: Change::Delete,
        ..baseline()
    };
    entry.observe(&config, deleted);
    assert!(entry.acknowledge(1));
    let pending = entry.pending().unwrap();
    assert_eq!(pending.notice, Notice::Deleted);
    assert_eq!(pending.action(HostState::Idle), Action::ReadOnDemand);
    assert!(entry.message().is_none());
}

#[test]
fn self_messages_foreign_keys_and_unsolicited_edits_are_silent() {
    let config = Config::parse("version=1").unwrap();
    let mut event = baseline();
    let mut entry = Entry::new(event.key);
    assert_eq!(
        entry.observe(&config, edit("preexisting card")),
        Decision::Ignore
    );
    let mut other = event.clone();
    other.key.channel_id = "99".to_owned().try_into().unwrap();
    assert_eq!(entry.observe(&config, other), Decision::Ignore);
    let Change::Create(message) = &mut event.change else {
        unreachable!()
    };
    message.author = Author::Bot {
        id: event.key.bot_id,
    };
    assert_eq!(entry.observe(&config, event), Decision::Ignore);
    assert!(entry.message().is_none());
    assert!(entry.pending().is_none());
}
