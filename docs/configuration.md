# Configuration reference

Use [`guild_relay::config::Config`](../src/config.rs) to set delivery and filtering for one subscription. The interactive `guild-relay bind` command prompts for a TOML file. The panel and agent requests supply the same settings as the `config` object in a subscription. Source selection and task instructions belong to the [subscription](agent-integration.md#request-approval-in-codex).

## Example

The smallest valid document is `version = 1`. This example accepts messages from users and webhooks when the body contains `Deployment` or `release`. It excludes drafts and selects the queue policy for text edits containing `delayed`.

```toml
version = 1

[filter]
include_sources = ["user", "webhook"]
include_keywords = ["Deployment", "release"]
exclude_keywords = ["draft"]

[[rules]]
event = "message.update"
changed_fields_any = ["content"]
mode = "immediate"
busy_policy = "queue"

[rules.filter]
include_keywords = ["delayed"]
```

An edit to `Deployment delayed` matches both filters. During an unblocked active turn, the inbox selects `Action::Queue`. GuildRelay holds the message locally until the conversation is idle, then selects `Action::Start`. An edit to `Deployment delayed draft` fails the main filter before the rule runs. If the recipient confirmed the earlier message, the entry prepares a retraction without the excluded body.

## Options and defaults

Set the required root `version` to the integer `1`. This identifies the configuration format. Use the separate `subscription.version` returned by `status` for changes to a saved binding. All other root sections are optional. Unknown keys and unsupported enum values fail parsing. Use the exact lowercase spellings below.

| Section and key | Default | Allowed values and effect |
|---|---|---|
| `delivery.mode` | `"batch"` | `"immediate"`, `"batch"` or `"on_demand"`. Sets the default for new messages. On-demand mode suppresses automatic actions across rules. Set `"on_demand"` explicitly in files for named readers. |
| `delivery.busy_policy` | `"merge"` | `"merge"`, `"steer"`, or `"queue"`. Controls immediate delivery when a turn is running. |
| `delivery.interval_seconds` | `30` | Batch interval in seconds. |
| `delivery.max_messages_per_batch` | `100` | Message count limit per batch. |
| `delivery.max_input_tokens` | `8000` | UTF-8 byte budget for one automatic input, including the 44-byte marker line, guidance, task, separators and serialized JSON. |
| `delivery.max_pending_messages` | `5000` | Maximum pending records per subscription. Status sets `capacity_warning` at 80% of capacity, rounded up. [Timed collection](panel.md#timed-collection) counts all retained records against its own limit. |
| `delivery.overflow` | `"preserve"` | At capacity, `"preserve"` and `"pause"` set `state=blocked` and `reason=backlog_full`. `"latest"` drops the oldest excess pending rows. Both blocking and dropping mark a gap. |
| `scope.ignore_self` | `true` | Reject bot-authored messages whose author ID equals the binding's bot ID. |
| `scope.include_public_threads` | `true` | Include public child threads of a channel unless the binding selects a particular message or direct replies. |
| `scope.include_private_threads` | `false` | Only `false` is valid. Inheriting private threads is disabled. |
| `lifecycle.mode` | `"follow_host"` | The only accepted lifetime value. Timed collection requires a separate local action. |
| `lifecycle.auto_resume` | `false` | Only `false` is valid. |
| `attachments.mode` | `"on_demand"` | `"on_demand"`, `"metadata_only"` or `"automatic"`. Automatic retrieval requires automatic delivery, explicit types and history permission. |
| `attachments.automatic_types` | `[]` | Exact MIME types from `image/png`, `image/jpeg`, `image/webp`, `image/gif`, `application/pdf` and `text/plain`. |
| `attachments.max_bytes` | `65536` | Total raw download budget for automatic files in one batch, from 1 to 4,194,304 bytes. The input budget also applies. [Explicit file requests](agent-integration.md#request-a-file) have a separate per-file limit. |
| `rules` | `[]` | Ordered array of rule tables. |

All numeric delivery limits accept integers from 1 through 4,294,967,295. See [delivery](delivery.md) for timing, oversized events and host restrictions.

## Filter matching

The main `[filter]` and each optional `[rules.filter]` use the same fields. Every field defaults to an empty array, which imposes no restriction.

| Include | Exclude | Values |
|---|---|---|
| `include_author_ids` | `exclude_author_ids` | Quoted [Discord IDs](message-processing.md#observation-format). User and bot messages use the author's ID. Webhooks use the webhook ID. |
| `include_sources` | `exclude_sources` | Any of `"user"`, `"bot"`, `"webhook"`. |
| `include_keywords` | `exclude_keywords` | Literal, case-sensitive substrings of `content`. Empty or whitespace-only keywords are invalid. Matching does not trim valid keywords or search embeds and attachments. |
| `include_role_ids` | `exclude_role_ids` | Quoted Discord role IDs. Match any selected role. Unknown membership fails either restriction. The server ID represents everyone. |
| `include_message_types` | `exclude_message_types` | Integers from 0 through 65,535, such as `0` for a default message and `19` for a reply. A missing type fails either restriction. |
| `include_patterns` | `exclude_patterns` | Rust regular expressions on message text. Use up to 16 patterns across the subscription, at most 256 UTF-8 bytes per pattern. Validation counts all patterns before compilation. Each compiled expression has a 256 KiB size limit. |
| `include_attachment_types` | None | Exact MIME types such as `image/png` or groups such as `image/*`. Blank entries are invalid. A nonempty list requires at least one matching attachment. A missing content type cannot match. |

Any matching exclusion wins. Each nonempty inclusion list must match at least one value. For example, an author match alone cannot satisfy a separate keyword requirement. With no filters, other bots and webhooks are eligible alongside users. The inbox applies the self-message check separately.

## Rule selection

Each `[[rules]]` table requires `event`, `mode` and `busy_policy`. The mode and busy policy accept the same values as their delivery counterparts. Set `event` to `"message.create"` or `"message.update"`. For updates, optionally set `changed_fields_any` to a list drawn from `"content"`, `"attachments"`, `"embeds"`, `"mentions"` and `"roles"`. The default is `[]`. A creation rule rejects a nonempty changed-field list.

1. The inbox applies the main filter before selecting a strategy. A rule cannot re-admit an excluded message.
2. When `delivery.mode` is `"on_demand"`, the subscription's mode and busy policy win.
3. Otherwise, the inbox uses the mode and busy policy of the first rule that matches the event and passes its optional filter. A rule with a nonempty `changed_fields_any` list also requires a change to at least one listed field.
4. With no matching rule, creations use the delivery defaults. Substantive updates use `"immediate"` and `"steer"`.

Deletion and filter retraction follow [recipient history](message-processing.md#withdrawals) independently of the rule list. They use the subscription-level on-demand setting when enabled. Otherwise they request immediate steering. Calling `Config::strategy` directly assumes the caller already checked eligibility.

## Load, change, and save

At the `bind` prompt, enter the path to a private UTF-8 TOML file. A relative path starts in the command's working directory. Leaving the prompt blank selects the [destination defaults](agent-integration.md#run-an-agent-session). An explicit file uses the table above. GuildRelay stores a copy with the binding. Editing the original file does not update a saved subscription. See [Create and edit](panel.md#create-and-edit) for the effect of replacing saved settings.

For Rust callers, use `Config::parse(text)` for a string or `Config::load(path)` for a file. Both perform semantic validation. Call `validate()` after modifying public fields or deserializing directly with Serde.

To restore a field's default, omit it from the input and parse again. Clear a filter with an empty list. Remove all rule tables to restore built-in selection. Use `Config::save(path)` in an existing private directory. It validates the whole value, serializes the settings, syncs a temporary file and atomically replaces the destination. Saving discards comments and original formatting. Serialize concurrent writes in the caller.

A TOML or type error returns `InvalidData` with a byte offset. The error omits the input line to avoid disclosing its contents. Validation errors identify the violated constraint. Correct the input and retry. An invalid save leaves the existing file intact. File access errors propagate to the caller. Keep credentials out of TOML.

See the [configuration tests](../tests/config.rs) for matching, precedence, and failed replacement cases.
