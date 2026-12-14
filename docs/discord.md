# Discord input

## Connect a bot

1. Follow Discord's [official setup](https://docs.discord.com/developers/quick-start/getting-started) and [token guidance](https://support-dev.discord.com/hc/en-us/articles/6470840524311-Why-can-t-I-copy-my-bot-s-token) for a dedicated bot. Install it only in permitted servers. Enable [Message Content](https://docs.discord.com/developers/events/gateway#message-content-intent) where approved.
2. Register the exact OAuth redirect `http://127.0.0.1:48487/discord` for the application. Grant View Channel on each intended source. Both the bot and subscriber need Read Message History for historical queries, individual message lookups, attachment retrieval and backlog verification. Obtain permission to share the data with the destination separately.
3. Use the [desktop panel](panel.md#connect-and-select-a-bot) or run `guild-relay connect` in an interactive terminal. The terminal command saves the connection in the [system credential store](storage.md). Enter the token at the hidden prompt and open the printed authorization link. Use the panel for a session-only connection. Keep credentials out of chat and command arguments.
4. Complete authorization within three minutes. GuildRelay requests `identify`, `guilds` and `guilds.members.read`, then exchanges the code with a PKCE verifier. It sends no client secret. Reconnect when the access token expires.

The server picker and [agent discovery](agent-integration.md#find-a-discord-source) intersect the first 200 guilds returned for each identity. Channel visibility requires effective View Channel permission for both the user and bot, including channel overrides. Public threads require a visible parent. These checks do not establish permission to share messages outside Discord.

### Connection problems

| Condition | Recovery |
|---|---|
| The credential store is unavailable | Restore access or use a temporary local connection. A failed credential check stops monitoring. Restart explicitly after restoring access. An in-flight request may finish first. |
| A saved record is unreadable | Stop active owners. Review **Remove invalid connection** in the local panel. The operation checks the record again under a lock and preserves the database key. For an unverified default connection, follow the [connection recovery instructions](agent-integration.md#recover-a-connection). |
| The authorization link does not open | Check the browser and the callback port. Use the interactive terminal command to open the printed link manually. |

## Normalize messages

Use `discord::Channel::observations` with the bot, guild, and actual channel already resolved. The caller supplies receipt time and a nonzero ordered source position. The method accepts a Gateway event name and its data object. REST snapshots use the same create conversion.

The adapter checks the channel and any supplied guild. It validates the complete list of bulk deletion IDs before expanding it into individual observations. The runtime commits each affected subscription separately. Partial edits preserve omitted fields. Replies retain only the referenced message ID. The adapter omits nested content, signed file URLs, thread starter references and explicitly non-rich embeds. Webhook identities take priority over the bot flag.

See [normalized message state](message-processing.md).

## Scope

Select a server text, announcement, forum or media channel, or a public thread. Private threads and direct messages are outside the supported scope. Use decimal strings for IDs. The optional `selection` object narrows a subscription.

| Field | Effect |
|---|---|
| `message` or `replies_to` | Track one message, or only direct replies to it. These settings are mutually exclusive. Neither inherits public child threads. |
| `post_owner`, `tags`, `posts` | Match the thread owner, any listed tag ID and `"all"`, `"first"` or `"replies"`. The default is `"all"`. The owner can differ from the message author. |
| `announcement_source` | Require a crossposted message whose reference identifies the selected source channel. |
| `embed_fields` | Keep named fields on rich embeds. Titles and descriptions remain eligible for change detection. An empty list keeps all fields. |
| `allow_history` | Enable explicit [history reads](agent-integration.md#explicit-history). The default is `false`. |

Within one conversation, the most specific binding wins before filtering. An exact message takes precedence over its channel. A public thread takes precedence over its parent. A paused, stopped or blocked narrower binding still prevents broader delivery. A thread event alone never counts as a new post.

## Live stream

GuildRelay requests `GUILDS`, `GUILD_MESSAGES` and `MESSAGE_CONTENT`. The runtime caches effective channel permissions by server. It fetches them on the next access check when the cache is missing or at least 45 seconds old. Reconnection and relevant channel, role, member and server events invalidate cached permissions. A live access denial can block the affected binding and clear its inbox.

Role filters use member roles supplied by Discord or an authorized lookup for that author. Only matching role IDs used by the binding enter encrypted message state. Delivery omits the role list. Webhooks fail configured role restrictions. GuildRelay evaluates roles when processing messages and edits. A role change alone does not trigger a new delivery.

If Discord reports that the author is no longer a server member during a role lookup, GuildRelay skips the historical item or retracts the affected live message. The subscription and other messages remain intact. Loss of the bot's or subscriber's membership revokes source access.

The Gateway connection uses Discord API v10 over TLS. It identifies on Hello, checks heartbeat acknowledgments, and resumes from the last dispatch accepted by the local event queue. Losing the session reports a gap. Authentication and intent failures stop automatic retries. Dropping the stream signals cancellation. In-flight connection attempts can take time to exit.

Within one session, replayed sequence numbers cannot move the cursor backward. A new session accepts its own initial sequence number. A partial edit to a known message whose body was filtered out can require a fresh authorized lookup. If that lookup returns Discord error `10008`, GuildRelay invalidates only the affected message. The store checks the subscription version under the write lock before saving the result.

A forum starter received before its thread event can trigger a metadata lookup. Only a public thread in the same server may inherit a parent route. A failed lookup can mark a coverage gap. Resuming a session retains public thread mappings while refreshing access. A new session rebuilds the mappings.
