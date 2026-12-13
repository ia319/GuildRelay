//! A busy target receives an urgent edit followed by bounded batches after it becomes idle.
use chrono::{DateTime, Duration, Utc};
use guild_relay::{
    config::Config,
    delivery::{self, Failure, Receiver},
    discord::Channel,
    inbox::{Action, HostState},
    storage::{Binding, Store},
};
use serde_json::{Value, json};

#[derive(Default)]
struct Target {
    delivered: Vec<Value>,
    batches: usize,
}

impl Receiver for Target {
    fn submit(&mut self, text: &str, id: &str, action: Action) -> Result<String, Failure> {
        assert!(text.starts_with(delivery::GUIDANCE));
        assert!(text.len() <= 8000);
        let payload: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(payload["delivery"]["id"], id);
        let events = payload["events"].as_array().unwrap();
        if self.delivered.is_empty() {
            assert_eq!(action, Action::Steer);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["type"], "message.update");
            assert_eq!(events[0]["message"]["id"], "50");
            assert_eq!(events[0]["message"]["content"], "final");
            assert_eq!(events[0]["change"]["revision"], 3);
        } else {
            assert_eq!(action, Action::Batch);
            assert!(events.iter().all(|e| e["type"] == "message.create"));
            self.batches += 1;
        }
        self.delivered.extend(events.iter().cloned());
        Ok("confirmed".into())
    }
}

#[test]
fn a_hundred_messages_keep_the_latest_edit_and_omit_a_cancelled_item() {
    let config = Config::parse("version=1").unwrap();
    let source: Channel =
        serde_json::from_value(json!({"bot":"1","guild":"2","channel":"3"})).unwrap();
    let binding = Binding {
        host: "test",
        conversation: "analysis",
        subscription: "feed",
        bot_id: source.bot,
        guild_id: source.guild,
        channel_id: source.channel,
    };
    let mut store = Store::open(std::path::Path::new(":memory:"), &[42; 32]).unwrap();
    let now: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
    let mut observations = Vec::new();
    for i in 1..=100u64 {
        let event = json!({"id":i.to_string(),"channel_id":"3","guild_id":"2","author":{"id":"7"},
            "timestamp":now,"content":format!("Entry {i}"),"embeds":[],"mentions":[],"attachments":[]});
        observations.extend(
            source
                .observations("MESSAGE_CREATE", &event, i.try_into().unwrap(), now)
                .unwrap(),
        );
    }
    for (seq, kind, event) in [
        (
            101u64,
            "MESSAGE_UPDATE",
            json!({"id":"50","channel_id":"3","content":"intermediate"}),
        ),
        (
            102,
            "MESSAGE_DELETE_BULK",
            json!({"ids":["60"],"channel_id":"3"}),
        ),
        (
            103,
            "MESSAGE_UPDATE",
            json!({"id":"50","channel_id":"3","content":"final"}),
        ),
    ] {
        observations.extend(
            source
                .observations(kind, &event, seq.try_into().unwrap(), now)
                .unwrap(),
        );
    }
    store
        .ingest(observations.into_iter().map(|o| (&binding, &config, o)))
        .unwrap();
    let mut target = Target::default();
    for _ in 0..=100 {
        let entries = store.pending(&binding, 100).unwrap();
        if entries.is_empty() {
            break;
        }
        let prepare = |state| {
            delivery::prepare(
                "feed",
                &entries,
                &config,
                state,
                now + Duration::seconds(31),
                "Summarize",
                false,
            )
            .unwrap()
        };
        assert!(prepare(HostState::UnrelatedTurn).is_none());
        assert!(prepare(HostState::Blocked).is_none());
        let active = prepare(HostState::EligibleTurn);
        let batch = if target.delivered.is_empty() {
            active.unwrap()
        } else {
            assert!(active.is_none());
            prepare(HostState::Idle).unwrap()
        };
        batch.send(&mut target, "Summarize").unwrap();
        for (key, revision) in batch.receipt.revisions {
            assert!(store.acknowledge(&binding, key, revision).unwrap());
        }
    }
    assert!(target.batches > 1);
    let ids: Vec<_> = target
        .delivered
        .iter()
        .map(|e| e["message"]["id"].as_str().unwrap())
        .collect();
    let expected: Vec<_> = std::iter::once(50)
        .chain((1..=100).filter(|i| !matches!(i, 50 | 60)))
        .map(|i| i.to_string())
        .collect();
    assert_eq!(ids, expected);
    assert!(store.pending(&binding, 100).unwrap().is_empty());
}
