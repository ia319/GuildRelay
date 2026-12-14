# Message processing

The Rust library accepts normalized observations for individual messages. The caller supplies the source, order, and authorized recipient. The examples below are inputs to [`message::Observation`](../src/message.rs). They contain synthetic data and can be deserialized with `serde_json::from_str::<Observation>`.

## Observation format

```json
{
  "key": {
    "bot_id": "11",
    "guild_id": "12",
    "channel_id": "13",
    "message_id": "14"
  },
  "position": 1,
  "received_at": "2026-01-01T00:00:01Z",
  "change": {
    "type": "message.create",
    "data": {
      "author": { "type": "user", "id": "15" },
      "created_at": "2026-01-01T00:00:00Z",
      "content": "Deployment scheduled",
      "attachments": [{ "id": "16", "filename": "log.txt", "size": 24 }],
      "embeds": [],
      "mentions": ["17"]
    }
  }
}
```

| Field | Contract |
|---|---|
| `key` | All four IDs are required. Use the actual channel ID, including the thread ID for a message in a thread. |
| `position` | Positive unsigned 64-bit integer. Supply increasing source positions for the same key, including across reconnects. |
| `received_at` | Receipt timestamp parsed as `DateTime<Utc>`. It orders pending work in storage. The source position controls event ordering. |
| `change` | A tagged object. Use `message.create` with a full snapshot, `message.update` with a partial edit, or `message.delete` without a payload. Expand bulk deletions into one observation per ID. |

Encode Discord IDs as decimal strings from `"1"` through `"18446744073709551615"`. Numbers, leading zeros, signs, and out-of-range strings fail deserialization. Use RFC 3339 timestamps with an explicit offset. Generate the input schema with `schemars::schema_for!(guild_relay::message::Observation)`. The schema describes IDs as strings. Rust deserialization also checks their numeric form and range.

### Full snapshots

Supply `author`, `created_at`, `content`, `attachments`, `embeds`, and `mentions`. Use an empty string for a known empty body and empty arrays for known empty lists. Do not turn unavailable content into an empty snapshot. Optional `edited_at` and `reply_to` accept a timestamp and a message ID respectively, or null. Omission also yields no value for these two fields.

- A user or bot author has `type` set to `user` or `bot` and an `id`. A webhook has `type` set to `webhook` and a `webhook_id`.
- `message_type` is the optional numeric Discord type. `role_ids` contains only selected role IDs used for filtering. An absent role list means unknown membership. The outgoing message omits this field.
- Each attachment carries `id`, `filename`, unsigned `size` in bytes, and optional `content_type`. Exclude download URLs.
- An embed has an optional `title` and `description`. Each element of `fields` contains a `name` and a `value`, both strings. Omitting `fields` gives an empty list. Select the relevant embed data before ingestion. The core compares every supplied embed field.
- `mentions` contains IDs. `reply_to` contains only the referenced message ID. Unknown input properties are rejected.

## Apply a partial edit

Apply this second observation to the same entry using the [configuration example](configuration.md#example).

```json
{
  "key": {
    "bot_id": "11",
    "guild_id": "12",
    "channel_id": "13",
    "message_id": "14"
  },
  "position": 2,
  "received_at": "2026-01-01T00:01:01Z",
  "change": {
    "type": "message.update",
    "data": {
      "content": "Deployment delayed",
      "edited_at": "2026-01-01T00:01:00Z"
    }
  }
}
```

The first observation creates revision 1. The edit creates revision 2 with `content` as its only changed field. The attachment and mention survive. With the example rule, an eligible active turn yields `Action::Queue`. The sender waits locally for an idle turn. Without a confirmed receipt for revision 1, the [delivery payload](delivery.md#payloads) contains `"replaces_revision": null`. Use the full snapshot from `Entry::message()` for the recipient's first delivery.

An edit accepts `content`, `attachments`, `embeds`, `mentions`, `role_ids` and `edited_at`. Omission preserves the field. An empty string clears the body. A supplied array replaces its entire list, including when empty. Explicit null is invalid in every edit field.

## Ordering and revisions

Use a separate `MessageState` for each key. Its initial revision is zero. `MessageState::apply` receives the position and change, so the caller must keep keys separate.

| Input | Effect |
|---|---|
| Newer full snapshot for an unknown or filtered message | `Created` establishes the snapshot and increments the revision. A newer create while the message is live advances the position without replacing it. |
| Newer edit for an unknown or filtered message | `NeedsSnapshot` leaves the position and revision unchanged. |
| Newer edit with changed text, ordered attachment IDs, embeds, mentions or selected roles | `Updated` lists the changed fields and increments the revision once. |
| Newer edit with no substantive difference | `Unchanged` advances the position and preserves the revision. The stored edit time or attachment metadata may still change. |
| Equal or lower position for a create or edit | `Stale` leaves state unchanged. |
| A newer source position with an earlier known edit timestamp | `Stale` protects the more recent Discord edit. |
| Loss of author membership during a role check on a live snapshot | The internal `MembershipLost` change produces `Retracted`, clears the snapshot and advances the revision. The wire format rejects this internal change. |
| First confirmed deletion | `Deleted` discards the snapshot and advances the revision, even if the supplied position is older. All subsequent observations for that retained key are stale. |

## Decisions and actions

Use one [`inbox::Entry`](../src/inbox.rs) per authorized binding and message key. Pass a validated configuration to `Entry::observe`. The result describes what happened to pending work.

| Decision | Meaning |
|---|---|
| `Ignore` | No pending work changed. Examples include a different key, a stale event, an edit to a never-observed message, and a metadata-only change. Internal state may still advance. |
| `NeedSnapshot` | A known message has no retained body after filtering. Obtain an authorized full snapshot before applying further partial edits. |
| `Pending` | A creation, update, deletion, or retraction is available through `pending()`. A newer notice replaces the earlier unsent notice. |
| `Cancel` | Drop the earlier pending item. No withdrawal is ready unless a matching receipt arrives. |

Each `Pending` records the revision, optional confirmed revision it replaces, receipt time, notice, mode, and busy policy. `Updated` lists fields changed by the latest edit. For the full state, read the entry. Apply [rule precedence](configuration.md#rule-selection) before interpreting `Pending::action`.

| Mode and busy policy | `Idle` | `EligibleTurn` | `UnrelatedTurn` | `Blocked` |
|---|---|---|---|---|
| `on_demand` | `ReadOnDemand` | `ReadOnDemand` | `ReadOnDemand` | `Hold` |
| `batch` | `Batch` | `Batch` | `Batch` | `Hold` |
| `immediate` with `merge` | `Start` | `Hold` | `Hold` | `Hold` |
| `immediate` with `steer` | `Start` | `Steer` | `Hold` | `Hold` |
| `immediate` with `queue` | `Start` | `Queue` | `Queue` | `Hold` |

The caller supplies the host state. `HostState::Blocked` holds automatic work during an approval wait or interruption. `State::Blocked` is a separate subscription state that stops intake, for example after the runtime detects lost access. A `Batch` decision still requires an idle host and a due batch. See [delivery](delivery.md#timing-and-busy-conversations) for dispatch behavior.

## Withdrawals

A Discord deletion produces `message.delete`. A snapshot that fails the self-message check or content filter loses its body and can produce `subscription.retract`. A filtered message can qualify again through a new full snapshot. Deletion is terminal while its marker exists.

- When a confirmed copy exists, queue one bodyless withdrawal for that recipient.
- When the first delivery is still unconfirmed, cancel pending content. Retain the revision information needed to reconcile a late receipt. A matching late receipt can release one withdrawal.
- When no copy is pending or confirmed, emit no notice. Other recipients retain their own state.

See [acknowledgments](storage.md#acknowledgments) for late-receipt examples and the [message](../tests/message.rs) and [inbox](../tests/inbox.rs) tests for concrete transitions.
