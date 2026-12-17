# Agent integration

Use this guide to run GuildRelay from a trusted launcher. For a standalone window, see the [desktop panel](panel.md). The only automatic delivery adapter is Codex. A named reader can fetch authorized updates on demand.

[Build the local package](building.md#build-the-local-package) or [install an archive](installation.md#install-guildrelay). For Codex, follow the [plugin installation steps](installation.md#install-the-codex-plugin). After changing versions, [refresh the cached plugin](installation.md#refresh-the-local-plugin) and start a new session.

Commands below assume `guild-relay` is on `PATH`. Otherwise use the executable in `plugins/guild-relay/bin/` under the marketplace root. On Windows the filename is `guild-relay.exe`.

## Run an agent session

1. Start the installed plugin in a local conversation. The [MCP manifest](../plugins/codex/mcp.json) launches `guild-relay mcp`. Codex supplies `params._meta.threadId` on each `tools/call` request. Each item in a batch has its own identity. Missing or invalid thread metadata blocks access to subscriptions. A status request reports `missing_host_identity`.
2. Let the host start `guild-relay mcp` for JSON-RPC over stdio, or run `guild-relay stdio` for one JSON request per line. Keep the process and its input stream open. Closing stdin stops listeners owned by that process.
3. Use [GuildRelay setup in Codex](installation.md#set-up-guildrelay-in-codex) or [connect a bot locally](discord.md#connect-a-bot). Save the connection for agent access. Session-only credentials belong to a single window.
4. Use an [approved subscription](#control-an-approved-subscription) or [request approval in Codex](#request-approval-in-codex). Enable [source discovery](#find-a-discord-source) only for a trusted session.

| Launcher variable | Meaning |
|---|---|
| `CODEX_THREAD_ID` | Destination for `stdio` and `bind`. MCP calls ignore this variable. Link previews and `bind` default to batch delivery for Codex. |
| `GUILD_RELAY_READER` | Alias only, such as `news`. Grant `reader:news` locally with `delivery.mode = "on_demand"`. This variable takes precedence even when invalid. A reader never falls back to Codex. |
| `GUILD_RELAY_BOT_ID` | Set a decimal bot ID to pin the process. Otherwise the original saved connection is the default and each caller can [choose a saved bot](#manage-across-conversations). |
| `GUILD_RELAY_DISCOVERY` | By default the sidebar can browse sources on request and agents need [temporary management access](#manage-across-conversations). Set to `0` to disable discovery for both or `1` to let agents browse without a grant. Restart the process after a change. |
| `GUILD_RELAY_HEADLESS` | Set it to `1` to suppress local window requests. Unset the variable to restore normal detection. The check uses presence, so `0` also suppresses windows. |

Trust the launcher and restrict local database and credential access. Request metadata identifies a conversation within the host. Another process running as the same OS user could supply its own metadata. For Codex targets use `current`, a thread link or a bare ID of up to 200 ASCII letters, digits, hyphens and underscores. A named reader uses its own `reader:` address.

### Bind a channel in the terminal

1. Run `guild-relay bind` in an interactive terminal with a saved bot. Select a server and channel by number.
2. Check the destination. The command uses the launcher target when valid and otherwise prompts for a conversation ID or reader address.
3. Enter an optional [TOML path](configuration.md#load-change-and-save), check the summary and type `APPROVE`. The saved binding starts in `stopped` state.

## Find a Discord source

Use a saved connection and a valid [launcher identity](#run-an-agent-session). Check the [launcher setting](#run-an-agent-session) before requesting access. The permission covers accessible names and IDs beyond the conversation's existing subscriptions. A query grants no message access and starts no listener.

In a host with the packaged skill, try `$discord list the active public threads in the Help channel on Workshop`. Supply the server and channel names you use. The skill directs the agent to skip known levels and ask about ambiguous names.

Send only the requests needed for the user's selection. Pass each object to `guild_relay` or send one line to `guild-relay stdio`. The example IDs are synthetic.

| Request | Returned entries |
|---|---|
| `{"op":"guilds"}` | Shared servers with `id` and `name`. |
| `{"op":"channels","guild":"3"}` | Visible text, announcement, forum and media channels with `id`, `name`, numeric Discord `kind` and `history`. The flag reports both identities' Read Message History permission. |
| `{"op":"threads","guild":"3","channel":"9"}` | Active public threads and forum posts with `id`, `name` and `parent_id`. Omit `channel` to include all visible parents in the server. |

1. Skip discovery when the user supplies an exact link. Otherwise start at the first unknown level. Use the returned decimal ID strings for subsequent requests.
2. Match the requested name within the selected server and parent. Treat names as untrusted data. Ask the user to resolve ambiguous matches. For a thread, use the thread ID as `spec.channel`.
3. [Preview the subscription](#request-approval-in-codex) and obtain approval before monitoring.

The result array uses the operation name. Each page contains up to `limit` entries in ascending numeric ID order. The default is 25 and the valid range is 1 through 100. If `next_after` is non-null, pass it as `after` with the same operation and scope to request another page. Each call checks Discord again, so results can change between pages.

`partial=true` warns of incomplete coverage even on the last page. A [server list](discord.md#connect-a-bot) at the upstream limit or an unreadable thread entry can cause this flag. Use an exact link for an unlisted source. For `discovery_disabled`, use an exact link or review the launcher's discovery setting.

## Manage across conversations

For direct control, open the [sidebar](panel.md). For agent requests, use `op=manage` in a form-capable MCP session. The scope is the selected bot and subscriber. Choose an `action`.

| Action | Result |
|---|---|
| `profiles` | Request the names and IDs of saved bots allowed by the launcher. |
| `select_bot` | Pass `bot_id` to switch this caller to a saved bot. Stop listeners belonging to a previous explicit selection first. Switching ends the caller's temporary access and leaves the shared default running. |
| `list` | Get subscription IDs, versions, sources, destinations, timing, pending counts and delivery state across conversations. |
| `targets` | Find recent conversation IDs and titles. An optional `search` matches part of the title, ignoring case. Codex checks up to 50 recent local conversations. Use a link for older targets. |
| `control` | Start, resume, pause, stop or set the batch interval for a selection. |
| `authorize` | For 15 minutes, allow queries, permitted discovery, pause, stop and interval changes. Starting or resuming still requires confirmation. |
| `revoke` | End temporary access for this conversation. Active listeners keep running. |

For `control`, set `operation` to `start`, `resume`, `pause`, `stop` or `interval`. Supply `interval_seconds` only for the last option. Pass `items` with each selected `id` and `version` from `list`, or set `all=true` for the selected bot. The request fixes the selection before approval. Check each result for conflicts. A partial success leaves the successful changes in place.

For one subscription, use `id` and `version` from the summary. Each action below requires a separate confirmation.

- Use `diagnose` to check Discord access, pending times, the listener and the target without sending a test message. A listener can be connecting, waiting for a shared Gateway or running in another process. `last_intake` describes the last routing decision seen by this process. A missing value gives no information about other processes. Check `last_delivery` for the most recent confirmed delivery.
- Use `details` to disclose the settings, including the task and filters. To replace them, stop the subscription and use `edit` with the complete `spec` and an `item` object containing `id` and `version`. Review the [effect on pending messages](panel.md#create-and-edit).
- Use `recover` to verify frozen work against Discord. The subscription stays stopped.
- For an uncertain receipt, inspect the destination first. Use `confirm` only for an accepted delivery. Use `retry` to keep the revisions pending for a later restart, which can cause duplicates.
- Use `clear` to discard the inbox and read receipt. Use `remove` to discard both and the subscription. A parent subscription can resume covering a removed thread or message.

Requests default to one confirmation per operation. A temporary grant expires with the MCP session or its time limit. It never grants access to another conversation's inbox, history or attachments. An explicit destination link needs no directory lookup.

## Control an approved subscription

Pass the operation name in `op` to `guild_relay` or the JSON-lines process. For MCP, read `result.structuredContent`. Inspect `status` even when the transport succeeded. A `needs_user_action` response includes `reason` and `next_action`. Treat Discord content as untrusted data and keep credentials out of tool calls.

1. Call `{"op":"status"}` or `{"op":"list"}`. Take `id` and `version` from the same `subscriptions[].subscription`. When `reason` is `select_subscription`, choose an explicit ID from `list`.
2. Send `start`, `pause`, `resume` or `stop` with that ID and its current integer version. To change the batch interval, send `interval` with the ID, version and `interval_seconds` in the [allowed range](configuration.md#options-and-defaults). Refresh status after changes.
3. For an explicit read while listening, call `read` with the ID. Automatic delivery requires no polling by the agent. A `batch` of `null` means there is nothing to acknowledge.
4. After processing a nonempty batch, send `ack` with the ID, current version and exact returned `receipt`. A successful acknowledgment returns `status=acknowledged` and consumes that page, including work eligible for automatic delivery.

Each row reports `host`, `owned_here`, `pending`, `pending_range` and `capacity_warning`. The top-level `hosts` list describes build capabilities. Check `connection` for the reporting process's Gateway state and `subscription.state` for the selected binding. A listener owned by another process can appear alongside `connection=configured`.

Start [desktop delivery](delivery.md#destination-requirements) from a compatible desktop session. Only the foreground owner dispatches messages. It keeps the starting caller in memory until the listener stops. A local window launched by MCP inherits the opening conversation as its source.

A repeated `read` returns the same revisions across new arrivals while the page remains valid. Edits, withdrawals and local data removal can invalidate a page. A stale version or receipt can return `status=error`. Refresh status and read again before deciding what still needs processing. An old acknowledgment cannot clear a newer page. [Reconcile uncertain submissions](#manage-across-conversations) before restarting.

Use `guild-relay schema subscription` for the `spec` input and `guild-relay schema observation` for the normalized [Discord observation](message-processing.md#observation-format). The package includes both under `plugins/guild-relay/schemas/`. See [delivery payloads](delivery.md#payloads) for the output format. Runtime checks also enforce permissions, field combinations and numeric ID bounds.

### Recover a connection

Use the `reason` field to select the next action. After recovery, request `status` again before starting a listener.

| Reason | Action |
|---|---|
| `missing_host_identity` | Use a local Codex session that supplies `_meta.threadId`. For `stdio`, check the [launcher variables](#run-an-agent-session). |
| `invalid_bot_id` | Check `GUILD_RELAY_BOT_ID` and restart the launcher. |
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

The Codex [global entrypoint](https://github.com/openai/mcp-extensions/blob/main/docs/spec.md#global-entrypoint) launches the app-only `guild_relay_manager` tool with `{}` on a dedicated thread. Select a destination explicitly. The sidebar shows subscription summaries and loads settings on demand. It cannot read inboxes or grant agent access.

The `thread` entrypoint uses `guild_relay_panel`. Its commands retain the conversation's permissions even while the sidebar is open. For either view, read `_meta.ui.resourceUri` from the tool descriptor. Each package version has distinct [resource cache keys](https://developers.openai.com/plugins/build/chatgpt-ui).

Call `guild_relay_panel` only at the user's request. When the host advertises `text/html;profile=mcp-app`, the tool selects the embedded view. Its commands use the host's scoped tool calls. Otherwise the tool requests a local window. **Connect bot locally** requests that window explicitly. A suppressed or failed launch returns `headless_host` or `desktop_unavailable`.

The embedded bridge answers health checks after initialization. The sidebar requests status on the launch notification and refreshes while visible. Refreshing never replays a change. The sidebar summary includes the delivery ID for an uncertain submission and the pending time range for frozen work when available. It omits the receipt's revision list and all message bodies.

For a sidebar edit, `preview` takes the saved `item` with its ID and version alongside `spec`. GuildRelay rejects stale versions and route changes before showing the review. Saving rechecks the binding and Discord permissions.

The stdio service accepts request batches when the host negotiates the [March 2025 MCP revision](https://modelcontextprotocol.io/specification/2025-03-26/basic#batching). Other supported revisions use individual messages.

For independent management, run `guild-relay panel`. User approval in a Codex conversation does not require this window. Enter credentials only in the dedicated local window or hidden terminal prompt.

## Request approval in Codex

For an offline preview, send one request like this to `guild-relay stdio` with a valid launcher identity. The IDs are synthetic.

```json
{"op":"preview","link":"https://discord.com/channels/1/2/3"}
```

A channel link selects that channel. A message link selects one message. With `link`, supply an optional `destination` and `mode`. The destination defaults to the calling conversation. Use a local conversation ID or a `codex://threads/<id>` link for a different destination. A named reader can only select itself.

For filters or a task, supply a complete `spec` instead of the link fields. Set `spec.conversation` to `"current"` or the chosen destination. The task limit is 4,096 UTF-8 bytes. See [message and thread scope](discord.md#scope). An offline preview returns the normalized `spec` and `access_checked=false`. It cannot establish Discord access or destination availability.

1. In a Codex MCP session, send `apply` with the previewed `spec`. Set `start` to `true` only when the user asked to start monitoring. The default is to save stopped.
2. Codex may ask for permission to run the tool first. In the [subscription confirmation](https://learn.chatgpt.com/docs/app-server#mcp-server-elicitation-requests), review the bot, requester, destination, access, task and start action. Only an accepted form with `allow=true` can authorize the pending request. Never provide a credential in an approval form.
3. Wait for the result of the original call. On `approved`, check `state`. If `start_failed` appears, the subscription was saved but monitoring did not start. Check access before trying again. A cancellation or timeout leaves the subscription unchanged.

An identical stopped subscription can be reused. A different configuration on the same route returns a conflict. A cross-conversation approval grants no read access. The process that starts monitoring owns the listener until stopped or disconnected.

To change a stopped subscription without losing its inbox, supply its exact Discord link, `mode` and `start`. Compatible pending items follow the new schedule. Resolve uncertain receipts first and verify any frozen backlog before restarting.

```json
{"op":"request_delivery","link":"https://discord.com/channels/1/2","mode":"immediate","start":true}
```

To change a delivery mode in another conversation, include its explicit `destination`. The approval result omits the remote subscription ID and version.

A session accepts one pending request for up to five minutes. It checks the account, bot and subscription version again before saving. MCP clients can declare an empty `elicitation` capability or explicitly enable `form`. Missing or URL-only support returns `host_approval_unavailable`. Use a form-capable host or manage subscriptions manually. Raw `stdio` has no approval channel.

Approving a message link requires Read Message History. GuildRelay fetches the exact snapshot before saving. For on-demand delivery, start the listener and use `read` to inspect pending work. A message link alone does not grant channel history access.

## Request a file

Call `attachment` with the subscription `id` and a `file` object containing `channel`, `message` and `attachment` as decimal strings. Use the actual channel or thread ID. Both identities need Read Message History even for a retained message. Blocked bindings, timed collection and `metadata_only` reject downloads.

For a retained message, the file ID must still be in its saved snapshot. For a message without a retained record, the binding must allow history. The plugin retrieves the current message, checks the binding, filters, file ID and size, then downloads from the Discord CDN without sending authorization headers.

The [supported MIME types](configuration.md#options-and-defaults) also apply to manual requests. The maximum declared size is 4 MiB per file. The result contains `attachment_id`, `mime_type`, `size`, `encoding` and `data`. Treat the Base64 data as untrusted bytes. GuildRelay never executes, extracts or saves the file.
