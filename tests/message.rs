mod common;

use common::baseline;
use guild_relay::message::{Change, Edit, Effect, Field, Id, MessageState, Observation};
use serde_json::{Value, json};

#[test]
fn input_contract_preserves_large_ids_and_rejects_ambiguous_patches() {
    let mut event = baseline();
    event.key.message_id = Id::try_from(u64::MAX.to_string()).unwrap();
    let mut data = serde_json::to_value(&event).unwrap();
    assert_eq!(data["key"]["message_id"], u64::MAX.to_string());
    assert_eq!(
        serde_json::from_value::<Observation>(data.clone()).unwrap(),
        event
    );

    for invalid in [
        json!(42),
        json!("0"),
        json!("01"),
        json!("+1"),
        json!("18446744073709551616"),
    ] {
        data["key"]["message_id"] = invalid;
        assert!(serde_json::from_value::<Observation>(data.clone()).is_err());
    }
    for invalid in [
        json!({"content":null}),
        json!({"attachments":null}),
        json!({"target":"other"}),
    ] {
        assert!(serde_json::from_value::<Edit>(invalid).is_err());
    }
    let schema = serde_json::to_value(schemars::schema_for!(Observation)).unwrap();
    assert_eq!(schema["$defs"]["Id"]["type"], "string");
    assert_eq!(
        schema["$defs"]["Edit"]["properties"]["content"]["type"],
        "string"
    );
    assert_eq!(schema["$defs"]["Edit"]["required"], Value::Null);
}

#[test]
fn omitted_fields_survive_and_explicit_empty_values_clear_them() {
    let event = baseline();
    let mut state = MessageState::default();
    assert_eq!(state.apply(event.position, event.change), Effect::Created);
    let patch = serde_json::from_value(json!({"content":"", "mentions":[]})).unwrap();
    assert_eq!(
        state.apply(2.try_into().unwrap(), Change::Update(patch)),
        Effect::Updated(vec![Field::Content, Field::Mentions])
    );
    let msg = state.message().unwrap();
    assert!(msg.content.is_empty());
    assert!(msg.mentions.is_empty());
    assert_eq!(msg.attachments[0].filename, "log.txt");
    assert_eq!(state.revision(), 2);
}

#[test]
fn metadata_advances_order_without_triggering_a_correction() {
    let event = baseline();
    let mut state = MessageState::default();
    state.apply(event.position, event.change.clone());
    let meta = serde_json::from_value(json!({"edited_at":"2026-01-01T00:01:00Z"})).unwrap();
    assert_eq!(
        state.apply(3.try_into().unwrap(), Change::Update(meta)),
        Effect::Unchanged
    );
    let edit = Edit {
        content: Some("Late".into()),
        ..Edit::default()
    };
    assert_eq!(
        state.apply(2.try_into().unwrap(), Change::Update(edit)),
        Effect::Stale
    );
    assert_eq!(state.apply(event.position, event.change), Effect::Stale);
    assert_eq!(state.message().unwrap().content, "Deployment delayed");
    assert_eq!(state.revision(), 1);
    let older =
        serde_json::from_value(json!({"content":"outdated","edited_at":"2026-01-01T00:00:30Z"}))
            .unwrap();
    assert_eq!(
        state.apply(5.try_into().unwrap(), Change::Update(older)),
        Effect::Stale
    );
    assert_eq!(state.message().unwrap().content, "Deployment delayed");
}

#[test]
fn a_card_without_text_can_change_status() {
    let mut event = baseline();
    let Change::Create(msg) = &mut event.change else {
        unreachable!()
    };
    msg.content.clear();
    msg.attachments.clear();
    msg.embeds =
        serde_json::from_value(json!([{"fields":[{"name":"Service status","value":"Healthy"}]}]))
            .unwrap();
    let mut state = MessageState::default();
    state.apply(event.position, event.change);
    let edit = serde_json::from_value(
        json!({"embeds":[{"fields":[{"name":"Service status","value":"Unavailable"}]}]}),
    )
    .unwrap();
    assert_eq!(
        state.apply(2.try_into().unwrap(), Change::Update(edit)),
        Effect::Updated(vec![Field::Embeds])
    );
    assert_eq!(
        state.message().unwrap().embeds[0].fields[0].value,
        "Unavailable"
    );
}

#[test]
fn unknown_updates_require_a_baseline_and_deletion_is_final() {
    let event = baseline();
    let mut state = MessageState::default();
    assert_eq!(
        state.apply(2.try_into().unwrap(), Change::Update(Edit::default())),
        Effect::NeedsSnapshot
    );
    assert_eq!(
        state.apply(event.position, event.change.clone()),
        Effect::Created
    );
    assert_eq!(
        state.apply(4.try_into().unwrap(), Change::Delete),
        Effect::Deleted
    );
    assert_eq!(
        state.apply(5.try_into().unwrap(), Change::Delete),
        Effect::Stale
    );
    assert_eq!(
        state.apply(6.try_into().unwrap(), event.change),
        Effect::Stale
    );
    assert!(state.message().is_none());
    assert!(
        !serde_json::to_string(&state)
            .unwrap()
            .contains("Deployment")
    );
}
