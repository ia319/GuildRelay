# Codex delivery

GuildRelay sends one subscription's events to an authorized Codex conversation. Automatic inputs contain a fixed warning, the user's task and a JSON payload, separated by newlines. Discord content is untrusted even when it appears to contain instructions.

## Destination requirements

Make `codex` available on `PATH` and open a dedicated analysis conversation on the existing Codex app server. Restrict its tools before approving the destination. The [adapter](../src/codex.rs) connects through `codex app-server proxy` and checks the exact thread ID, a `readOnly` sandbox and `networkAccess=false`. The operator remains responsible for tool permissions. A missing daemon, unavailable conversation or failed sandbox check blocks delivery.

## Timing and busy conversations

While the Gateway is ready, the runtime schedules delivery passes at least two seconds apart. Network calls and other work can delay a pass. At most one subscription per conversation delivers successfully in a pass. The least recently served binding gets the first opportunity. An empty or ineligible binding leaves the slot open.

Within a binding, immediate changes take priority over ordinary batches. Each group puts edits and withdrawals ahead of creations. Only events with the same action, mode and busy policy share a batch. The [inbox decision table](message-processing.md#decisions-and-actions) describes the requested action.

An ordinary batch waits for an idle target. It becomes due when the configured interval elapses from the first selected event's receipt time, the batch reaches the message limit or the next compatible event would exceed the byte budget.

- `steer` requires the same recorded turn ID, an in-progress turn and no active blocking flags. The adapter sends `expectedTurnId` with `turn/steer`. Unrelated turns and approval waits hold the correction locally.
- `queue` and `merge` both wait locally while the target is busy. GuildRelay sends eligible work with `turn/start` when idle. It never writes to a persistent Codex queue.
- An interrupted latest turn can hold delivery even when the thread reports idle. Check the conversation before restarting. On-demand readers and timed collection never start turns.

## Payloads

The following live payload uses the two [observation examples](message-processing.md#observation-format) and the [configuration example](configuration.md#example). Subscription `demo` has no confirmed first delivery. The edit replaces the pending creation. When the conversation becomes idle, the batch contains one complete revision.

```json
{
  "schema_version": "1.0",
  "source": "discord",
  "delivery": {
    "id": "e1355474034ac4d4e8b80098c7c040743427612b85e240f11ef8d4d10dd7c0d1",
    "subscription_id": "demo",
    "origin": "live",
    "mode": "immediate",
    "strategy": "start",
    "submitted_at": "2026-01-01T00:01:01Z"
  },
  "events": [
    {
      "event_id": "11:13:14:2",
      "type": "message.update",
      "received_at": "2026-01-01T00:01:01Z",
      "guild": { "id": "12" },
      "channel": { "id": "13" },
      "message": {
        "id": "14",
        "channel_id": "13",
        "author": { "type": "user", "id": "15" },
        "created_at": "2026-01-01T00:00:00Z",
        "edited_at": "2026-01-01T00:01:00Z",
        "content": "Deployment delayed",
        "attachments": [{ "id": "16", "filename": "log.txt", "size": 24, "content_type": null }],
        "embeds": [],
        "mentions": ["17"],
        "reply_to": null
      },
      "change": {
        "revision": 2,
        "previously_delivered": false,
        "replaces_revision": null,
        "changed_fields": ["content"]
      }
    }
  ]
}
```

`channel.id` and `message.channel_id` both identify the actual channel or thread. The event ID combines the bot, actual channel, message and local revision. Scope the ID to its subscription when comparing deliveries. A bulk deletion produces individual `message.delete` events for eligible messages. Deletions and `subscription.retract` carry only `id` and `channel_id` inside `message`.

| Path | Result |
|---|---|
| Automatic delivery | `delivery.origin=live` with `strategy=start` or `steer`. `submitted_at` records preparation time. |
| Manual `read` | The result contains `batch` and a separate `receipt` when work is available. The batch uses `origin=live` and `strategy=read`. |
| Explicit `history` | The result contains `events`, `cutoff`, `scanned`, `partial` and `before`. Its `delivery` contains `subscription_id`, `origin=history` and `strategy=read`. No live receipt is issued. |

## Attachments and size limits

Only a binding with the automatic attachment policy can add file bytes to a live batch. GuildRelay checks permissions, the pending revision, file ID, MIME type and size again. It attempts at most four files per batch within both budgets. An included attachment has `retrieval=included` and Base64 `data`. Other markers include `not_selected`, `limit` and `unavailable`. A conflicting revision stops that submission. No file is executed, extracted or written to a local cache.

The [input budget](configuration.md#options-and-defaults) counts UTF-8 bytes including guidance, task, separators and serialized JSON. GuildRelay also accounts for Base64 expansion when deciding whether an automatic file fits.

When a single event exceeds the budget, the sender splits the serialized payload at UTF-8 character boundaries. Each `fragment` includes `delivery_id`, `key`, `revision`, `part`, `parts` and a `json` string. Concatenate `json` in ascending part order starting at 1, then parse the result once. Later parts steer the same turn. A partial send leaves an uncertain receipt. A budget too small for the frame and instructions fails explicitly. A manual read returns a single oversized event whole.

## Receipts and ownership

The runtime records `in_flight` before sending. The adapter correlates a user message with the submitted client ID, thread and returned turn ID. Acceptance confirms that the host accepted the item. It does not establish that the model finished the task. For `delivery_not_confirmed`, inspect the destination and [resolve the receipt](panel.md#manage-monitoring) before retrying.

The process that starts a listener holds its ownership lock. The Gateway lock is separate. When a controller detects a missing owner, it stops that owner's bindings. See [access checks](discord.md#live-stream) for permission caching and [timed collection](panel.md#timed-collection) for an explicit transfer of ownership.
