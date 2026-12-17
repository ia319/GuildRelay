# Desktop panel

Open **GuildRelay** in Codex. Opening a view starts no listener.

- **Sidebar** — Review the selected bot's subscriptions across conversations as soon as the page opens. Confirm changes such as starting a listener or removing a subscription on the page. Opening the sidebar grants no permissions to an agent.
- **Conversation panel** — Manage subscriptions for this conversation. The editor fills in the destination.

For a standalone window, run `guild-relay panel` on a local desktop or use the [package launcher](installation.md#install-guildrelay). See [system requirements](installation.md#system-requirements), [build options](building.md#build-the-executable) and [verification limits](installation.md#verification-limits). A build without the `desktop` feature supports the CLI and embedded resource only.

## Connect and select a bot

1. Expand **How to set up a bot** for the [Discord setup](discord.md#connect-a-bot) links and OAuth redirect. In an embedded panel, choose **Connect bot locally** for credential entry.
2. Choose **Connect bot** and enter the token in the separate credential window. Select **Save in the system credential store** to share the connection with local agent processes. Leave it unchecked for an in-memory session. Its subscriptions disappear when the window closes.
3. Choose **Authorize with Discord** and complete authorization in the browser. Keep the main window open. Only the temporary OAuth callback uses a loopback HTTP listener.

- In the sidebar, use **Choose bot** to switch saved profiles for this view. Other conversations keep their own selections.
- In the local window under **Settings**, choose **Add or update a bot** to save another connection. If a different session owns active listeners, the action reads **Add a bot**. Check the bot ID when names overlap.
- To switch profiles, stop listeners owned by this window, then select **Choose a saved bot**. For an in-memory connection, use **Disconnect session** first. Use a separate window for each simultaneous bot.
- Before replacing or forgetting saved credentials, stop all listeners for that bot and account. **Forget connection** removes the selected credential. Encrypted subscriptions, other bots and Discord-side authorization remain intact.

If **Check the selected bot** appears, follow the [connection recovery instructions](agent-integration.md#recover-a-connection). A window pinned to one bot cannot remove an unidentified default credential.

## Create and edit

1. Choose **New subscription**. In **General**, paste a Discord channel, public thread or message link. To pick a source by name, use **Choose server and channel** in the embedded view or select a server in the local window. The sidebar loads names on request unless the [launcher disables discovery](agent-integration.md#run-an-agent-session).
2. In the sidebar or local window, use **Find recent conversations** to list up to 50 recent local Codex threads. Choose a [restricted destination](delivery.md#destination-requirements) or enter its ID. The sidebar also accepts a Codex thread link. The local window accepts `reader:alias` for on-demand use.
3. Set the delivery mode and task. In **Filters**, choose sender types and add keywords with **Enter** or **Add**. Paste one value per line for multiple entries. A comma stays in the value. **Preview** includes unfinished entries. Empty filters accept all eligible senders except the bot itself by default. Use **Messages** for posts, replies and specific fields.
4. In **Rules**, use **Add rule** to choose an event and delivery strategy. Narrow a rule with **Additional filters**. Move rules up or down to change the [first match](configuration.md#rule-selection). **On demand** overrides the rules. Set delivery limits, history access and allowed [attachment types](configuration.md#options-and-defaults) in **Advanced**.
5. Choose **Preview** to check the source, destination, permissions and rule order. Edits show changed settings first. Use **Show JSON** for the full specification. **Back** returns to the same tab with your draft intact.
6. Choose **Save stopped** to save without listening or **Save and start** to begin monitoring. In a conversation panel, approve the request in Codex. Embedded edits save stopped. If starting fails, check the saved subscription before trying again.

For a change of delivery mode, keep the inbox and filters by [requesting approval in Codex](agent-integration.md#request-approval-in-codex). Resolve uncertain deliveries before switching.

Stop monitoring before choosing **Edit subscription**. Saving keeps the inbox and recalculates delivery for pending messages. If the new filter excludes pending work, the new capacity is too small or a changed selection needs data that was never stored, GuildRelay rejects the edit. Process the backlog first.

To change the channel, message or destination, choose **View settings** and **New from these settings** in the sidebar or local window. Choose a new source and destination. Check the copied task, filters, rules and permissions. The original subscription and its inbox stay separate.

## Manage monitoring

Select a subscription to show its delivery controls beside the list or directly below the selected row on narrow screens. Check the channel and destination above the controls. **Details** shows identifiers, delivery status and pending count. **View settings** loads the selected subscription’s configuration in the sidebar.

Closing a standalone window ends monitoring owned by that window. Closing an embedded view leaves its host process running.

| Action | Effect |
|---|---|
| **Pause** and **Resume** | Suspend intake and delivery. Resume with retained work and new events. The process that resumes the subscription becomes its owner. |
| **Stop** | Release the owner and freeze pending work. With a backlog, verify or clear the retained messages before starting again. |
| **Stop all** | Review the selected bot’s active and paused subscriptions. If one has changed, GuildRelay skips it and continues with the others. Check the refreshed list for any listeners still running. |
| **Read pending** | In the destination or local window, inspect a batch while listening. Confirm **Mark this batch read** to consume the displayed batch and remove it from future automatic delivery. |
| **View history** | In the destination or local window, request up to 20 matches using the approved [history scope](agent-integration.md#explicit-history). |
| **Clear local data** | Discard the selected binding's inbox and read receipt. The binding remains. |
| **Remove subscription** | Discard the inbox, read receipt and grant. Removing a narrow binding can restore coverage under its parent. |

Use **Check delivery** in an embedded panel to inspect Discord access and target availability. If a submission is uncertain, match its delivery ID in the destination conversation. Choose **Confirm delivered** only when the destination accepted the exact item. **Keep pending** permits a retry that could duplicate it. Both choices leave the binding stopped.

For frozen work, select **Verify retained messages**, review the destination and pending time range, then choose **Verify and allow restart**. Verification checks source access and compares retained bodies with current Discord snapshots. It requires Read Message History. If verification fails, check permissions and message changes before deciding whether to clear the data. Successful verification leaves the binding stopped until you choose **Start**.

## Timed collection

1. In the standalone window, select a stopped subscription with no backlog or a listening subscription. Resolve any uncertain submission first.
2. Choose **Timed collection**. Set a duration of 1 to 1,440 minutes. Set the record limit above the retained count and at or below `delivery.max_pending_messages`. Existing records and deletion markers count toward the limit.
3. Confirm **Collect without delivery**. The window takes ownership. Keep the window open even if you close the agent session.

The window shows **Collecting only**, the limits and **Stop**. During collection, pending reads, history, file downloads and automatic delivery are suspended. Reaching either limit, losing the window or stopping freezes pending work. Follow the [recovery procedure](#manage-monitoring) to restart. An agent cannot authorize timed collection. GuildRelay installs no system service and cannot wake an exited host.

## Offline checks

From the repository root, run `python -X utf8 -B tests/panel.py` with Python 3.11 or newer, Playwright and Chromium installed. Set `GUILD_RELAY_TEST_BROWSER` to a compatible browser executable if needed. These checks assemble the page from source and inject synthetic transports. They do not connect to Discord or control a live agent.

On a Windows desktop with WebView2, run `cargo test --locked --bin guild-relay local_panel_completes -- --ignored`. This additional test opens two hidden WebViews, exercises the native IPC round trip, and submits synthetic input to an isolated test handler. It does not contact a service or access saved credentials.
