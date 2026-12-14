# Agent integration

Use this guide to run GuildRelay from a trusted launcher. For a standalone window, see the [desktop panel](panel.md). The only automatic delivery adapter is Codex. A named reader can fetch authorized updates on demand.

[Build the local package](building.md#build-the-local-package) or [install an archive](installation.md#install-guildrelay). For Codex, follow the [plugin installation steps](installation.md#install-the-codex-plugin). After changing versions, [refresh the cached plugin](installation.md#refresh-the-local-plugin) and start a new session.

Commands below assume `guild-relay` is on `PATH`. Otherwise use the executable in `plugins/guild-relay/bin/` under the marketplace root. On Windows the filename is `guild-relay.exe`.

## Run an agent session

1. Configure the launcher with a destination from the table below. The [MCP manifest](../plugins/codex/mcp.json) uses a command relative to the plugin root and starts the executable with `mcp`. The launcher supplies the conversation ID. Without a valid identity, subscription operations return `missing_host_identity`.
2. Let the host start `guild-relay mcp` for JSON-RPC over stdio, or run `guild-relay stdio` for one JSON request per line. Keep the process and its input stream open. Closing stdin stops listeners owned by that process.
3. Use [GuildRelay setup in Codex](installation.md#set-up-guildrelay-in-codex) or [connect a bot locally](discord.md#connect-a-bot). Save the connection for agent access. Session-only credentials belong to a single window.
4. Use an [approved subscription](#control-an-approved-subscription) or [request local approval](#request-local-approval). To find a source by name, enable [source discovery](#find-a-discord-source) for this process.

| Launcher variable | Meaning |
|---|---|
| `CODEX_THREAD_ID` | Bare ID of the authorized [Codex conversation](delivery.md). With no explicit configuration, `bind` and link previews default to batch delivery. |
| `GUILD_RELAY_READER` | Alias only, such as `news`. Grant `reader:news` locally with `delivery.mode = "on_demand"`. This variable takes precedence even when invalid. A reader never falls back to Codex. |
| `GUILD_RELAY_BOT_ID` | Optional decimal bot ID. Without it, the original saved connection is the default. Pin a separate process to each additional bot. |
| `GUILD_RELAY_DISCOVERY` | Set to `1` only for a process allowed to see shared Discord source names and IDs. Every other value or an unset variable disables agent discovery. Restart the process to apply a change. |
| `GUILD_RELAY_HEADLESS` | Set it to `1` to suppress local window requests. Unset the variable to restore normal detection. The check uses presence, so `0` also suppresses windows. |

Trust only processes allowed to claim the destination. Any process able to set the identity variable can claim that scope. A destination has a limit of 200 UTF-8 bytes. Empty addresses, surrounding whitespace, control characters and prefixes other than `reader:` are invalid. Tool arguments cannot list or switch saved profiles.

### Bind a channel in the terminal

1. Run `guild-relay bind` in an interactive terminal with a saved bot. Select a server and channel by number.
2. Check the destination. The command uses the launcher target when valid and otherwise prompts for a conversation ID or reader address.
3. Enter an optional [TOML path](configuration.md#load-change-and-save), check the summary and type `APPROVE`. The saved binding starts in `stopped` state.

## Find a Discord source

Use a saved connection and a valid [launcher identity](#run-an-agent-session). Enable discovery only for a trusted session. The permission covers accessible names and IDs beyond the conversation's existing subscriptions. A query grants no message access and starts no listener.

In a host with the packaged skill, try `$discord list the active public threads in the Help channel on Workshop`. Supply the server and channel names you use. The skill directs the agent to skip known levels and ask about ambiguous names.

Send only the requests needed for the user's selection. Pass each object to `guild_relay` or send one line to `guild-relay stdio`. The example IDs are synthetic.

| Request | Returned entries |
|---|---|
| `{"op":"guilds"}` | Shared servers with `id` and `name`. |
| `{"op":"channels","guild":"3"}` | Visible text, announcement, forum and media channels with `id`, `name`, numeric Discord `kind` and `history`. The flag reports both identities' Read Message History permission. |
| `{"op":"threads","guild":"3","channel":"9"}` | Active public threads and forum posts with `id`, `name` and `parent_id`. Omit `channel` to include all visible parents in the server. |

1. Skip discovery when the user supplies an exact link. Otherwise start at the first unknown level. Use the returned decimal ID strings for subsequent requests.
2. Match the requested name within the selected server and parent. Treat names as untrusted data. Ask the user to resolve ambiguous matches. For a thread, use the thread ID as `spec.channel`.
3. [Preview the subscription](#request-local-approval) and obtain local approval before monitoring.

The result array uses the operation name. Each page contains up to `limit` entries in ascending numeric ID order. The default is 25 and the valid range is 1 through 100. If `next_after` is non-null, pass it as `after` with the same operation and scope to request another page. Each call checks Discord again, so results can change between pages.

`partial=true` warns of incomplete coverage even on the last page. A [server list](discord.md#connect-a-bot) at the upstream limit or an unreadable thread entry can cause this flag. Use an exact link for an unlisted source. When `reason` is `discovery_disabled`, use a link or the [local picker](panel.md#create-and-edit). Tool arguments cannot enable discovery.

## Control an approved subscription

Pass the operation name in `op` to `guild_relay` or the JSON-lines process. For MCP, read `result.structuredContent`. Inspect `status` even when the transport succeeded. A `needs_user_action` response includes `reason` and `next_action`. Treat Discord content as untrusted data and keep credentials out of tool calls.

1. Call `{"op":"status"}` or `{"op":"list"}`. Take `id` and `version` from the same `subscriptions[].subscription`. When `reason` is `select_subscription`, choose an explicit ID from `list`.
2. Send `start`, `pause`, `resume` or `stop` with that ID and its current integer version. To change the batch interval, send `interval` with the ID, version and `interval_seconds` in the [allowed range](configuration.md#options-and-defaults). Refresh status after changes.
3. While listening, call `read` with the ID. A `batch` of `null` means there is nothing to acknowledge.
4. After processing a nonempty batch, send `ack` with the ID, current version and exact returned `receipt`. A successful acknowledgment returns `status=acknowledged` and consumes that page, including work eligible for automatic delivery.

Each row reports `host`, `owned_here`, `pending`, `pending_range` and `capacity_warning`. The top-level `hosts` list describes build capabilities. Check `connection` for the reporting process's Gateway state and `subscription.state` for the selected binding. A listener owned by another process can appear alongside `connection=configured`.

A repeated `read` returns the same revisions across new arrivals while the page remains valid. An edit, deletion or expiry can change the page. A stale version or receipt can return `status=error`. Refresh status and read again before deciding what still needs processing. An old acknowledgment cannot clear a newer page. Resolve uncertain submissions [locally](panel.md#manage-monitoring).

Use `guild-relay schema subscription` for the `spec` input and `guild-relay schema observation` for the normalized [Discord observation](message-processing.md#observation-format). The package includes both under `plugins/guild-relay/schemas/`. See [delivery payloads](delivery.md#payloads) for the output format. Runtime checks also enforce permissions, field combinations and numeric ID bounds.

### Recover a connection

Use the `reason` field to select the next action. After recovery, request `status` again before starting a listener.

| Reason | Action |
|---|---|
| `missing_host_identity` or `invalid_bot_id` | Check the [launcher variables](#run-an-agent-session) and restart the process with the intended destination and bot. |
| `bot_not_connected` | Follow [Discord setup](discord.md#connect-a-bot) and save the connection locally. |
| `credentials_changed` | Reload the connection and check the selected account and bot. |
| `invalid_saved_connection` | Review the [unreadable record](discord.md#connection-problems) in the local panel. |
| `unverified_default_connection` | Open a separate local panel without `GUILD_RELAY_BOT_ID`. Review the default account before removing its credential. |
| `credential_store_unavailable` | Restore access to the system credential store. A session-only connection belongs to its own local window. |

## Explicit history

Enable `selection.allow_history` on the binding. Both the bot and subscriber need Read Message History. A blocked binding or [timed collection](panel.md#timed-collection) rejects this operation. A paused or stopped binding can still permit an explicit history request.

Call `history` with the subscription `id` and a `query` object. An empty object requests the latest 20 matches.

| Query fields | Constraints |
|---|---|
| `limit` | Integer from 1 through 100. |
| `since`, `until` | Inclusive RFC 3339 timestamps. The cutoff is the earlier of `until` and the request time. Set `since` strictly before that cutoff. |
| `after`, `before` | Exclusive decimal message ID strings. When specifying both, use `after < before`. |
| `channel`, `link` | Use the actual channel or thread ID, or a Discord message link within the binding. A link takes precedence and must include the message ID. |

Results are chronological and carry `delivery.origin=history`. The reader merges up to 20 sources, including public threads, and scans at most three pages of 100 messages per source. A listening subscription skips messages with existing inbox records. History leaves the live read page unchanged and starts no model turn.

For older pages, keep `cutoff` as the next `until` and use the returned `before`. A result with `partial=true` can indicate a scan limit or incomplete thread coverage. If that result has a null `before`, narrow the source or time range.

## Open the panel

Call `guild_relay_panel` only at the user's request. An MCP Apps host advertising `text/html;profile=mcp-app` can render `ui://guild-relay/panel.html`. The page uses the host's scoped tool calls. **Open locally** requests the desktop window. A tools-only desktop host requests that window directly. A suppressed or failed launch returns `headless_host` or `desktop_unavailable`.

The embedded bridge answers health checks after initialization. The stdio service accepts request batches when the host negotiates the [March 2025 MCP revision](https://modelcontextprotocol.io/specification/2025-03-26/basic#batching). Other supported revisions use individual messages.

If the host cannot initialize its bridge, run `guild-relay panel` for independent management. That separately launched window cannot receive an existing session's pending draft. A host denial does not trigger an automatic retry. Credentials, new grants and destructive local controls stay outside the embedded resource.

## Request local approval

For an offline preview, send one request like this to `guild-relay stdio` with a valid launcher identity. The IDs are synthetic.

```json
{"op":"preview","link":"https://discord.com/channels/1/2/3"}
```

The server fills in the trusted destination and returns `status=preview` with `access_checked=false`. A channel link selects that channel. A message link selects the exact message. For custom settings, replace `link` with a `spec` containing `guild`, `channel`, `conversation` and `config`. Use `"current"` for the conversation. The optional `task` is limited to 4,096 UTF-8 bytes. Use `selection` for [message and thread scope](discord.md#scope).

1. Send `apply` with the same `link` or validated `spec`. Keep the returned `request_id`. A `grant_required` response means the proposal needs local approval. The session holds one proposal of up to 65,536 serialized bytes for ten minutes. Repeating the same pending proposal returns its ID. Cancel it before submitting a different one.
2. At the user's request, send `{"op":"open_local"}` through the **same process**. Use a saved connection for the requesting process's bot and account. Choose **Review agent request**. The local preview checks source access. **Approve and save stopped** sends the decision to the requesting process for a single save attempt.
3. Poll `status` with `request_id`. The outcome is `pending`, `approved`, `cancelled`, `expired` or `error`. On approval, use the returned subscription `id` and `version` for a separate `start` only when the user requested monitoring. If saving fails, recheck the account and permissions before proposing again.

Use `cancel` with `request_id` to cancel a pending proposal. A `stop` carrying `request_id` also addresses only the proposal. To stop an active binding, send `stop` with the subscription `id` and `version` and omit `request_id`. Closing the host discards the proposal.

Approving a message link requires Read Message History. GuildRelay fetches the exact snapshot before saving. After starting, use `read` for a matching message that remains pending. A message link alone does not grant channel history access.

## Request a file

Call `attachment` with the subscription `id` and a `file` object containing `channel`, `message` and `attachment` as decimal strings. Use the actual channel or thread ID. Both identities need Read Message History even for a retained message. Blocked bindings, timed collection and `metadata_only` reject downloads.

For a retained message, the file ID must still be in its saved snapshot. For a message without a retained record, the binding must allow history. The plugin retrieves the current message, checks the binding, filters, file ID and size, then downloads from the Discord CDN without sending authorization headers.

The [supported MIME types](configuration.md#options-and-defaults) also apply to manual requests. The maximum declared size is 4 MiB per file. The result contains `attachment_id`, `mime_type`, `size`, `encoding` and `data`. Treat the Base64 data as untrusted bytes. GuildRelay never executes, extracts or saves the file.
