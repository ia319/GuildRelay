use guild_relay::message::Observation;
use serde_json::json;

/// An authorized baseline, including a file without a download URL.
pub fn baseline() -> Observation {
    serde_json::from_value(json!({
        "key": {"bot_id": "11", "guild_id": "12", "channel_id": "13", "message_id": "14"},
        "position": 1,
        "received_at": "2026-01-01T00:00:01Z",
        "change": {"type": "message.create", "data": {
            "author": {"type": "user", "id": "15"},
            "created_at": "2026-01-01T00:00:00Z",
            "content": "Deployment delayed",
            "attachments": [{"id": "16", "filename": "log.txt", "size": 24}],
            "embeds": [],
            "mentions": ["17"]
        }}
    }))
    .unwrap()
}
