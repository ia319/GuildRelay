# Desktop panel

In Codex, look for **GuildRelay** in the sidebar or the conversation's side panel. If neither entry appears, ask Codex to open the GuildRelay panel. Opening it starts no listener.

For a standalone window, run `guild-relay panel` on a local desktop or use the [package launcher](installation.md#install-guildrelay). See [system requirements](installation.md#system-requirements), [build options](building.md#build-the-executable) and [verification limits](installation.md#verification-limits). A build without the `desktop` feature supports the CLI and embedded resource only.

## Connect and select a bot

1. Expand **How to set up a bot** for the [Discord setup](discord.md#connect-a-bot) links and OAuth redirect. In an embedded panel, choose **Open locally** for credential entry.
2. Choose **Connect bot** and enter the token in the separate credential window. Select **Save in the system credential store** to share the connection with local agent processes. Leave it unchecked for an in-memory session. Its subscriptions disappear when the window closes.
3. Choose **Authorize with Discord** and complete authorization in the browser. Keep the main window open. Only the temporary OAuth callback uses a loopback HTTP listener.

- Under **Settings**, choose **Add or update a bot** to save another connection. If a different session owns active listeners, the action reads **Add a bot**. Check the bot ID when names overlap.
- To switch profiles, stop listeners owned by this window, then select **Choose a saved bot**. For an in-memory connection, use **Disconnect session** first. Use a separate window for each simultaneous bot.
- Before replacing or forgetting saved credentials, stop all listeners for that bot and account. **Forget connection** removes the selected credential. Encrypted subscriptions, other bots and Discord-side authorization remain intact.

If **Check the selected bot** appears, follow the [connection recovery instructions](agent-integration.md#recover-a-connection). A window pinned to one bot cannot remove an unidentified default credential.

## Create and edit

1. In the standalone window, choose **New subscription**. Paste a Discord channel, public thread or message link, or choose a shared server and a visible source.
2. Use **Find recent conversations** to list up to 50 recent local Codex threads. Choose a dedicated [restricted destination](delivery.md#destination-requirements), enter a conversation ID or supply `reader:alias` for on-demand use.
3. Set the delivery mode. Expand **Filters and threads** or **Message and post selection** to narrow the source. Enter one filter value per line. Empty filters accept all eligible senders except the bot itself by default.
4. Under **Delivery rules and access**, set the task, history access and [attachment policy](configuration.md#options-and-defaults). Enter ordered rules as a JSON array. The [configuration example](configuration.md#example) shows the equivalent TOML for terminal use.
5. Select **Preview** to check the resolved source, destination and effective JSON. **Save stopped** leaves monitoring off. **Save and start** saves first and then starts monitoring in this window. If starting fails, check the saved subscription before trying again.

For a change of delivery mode, keep the inbox and filters by [requesting approval in Codex](agent-integration.md#request-approval-in-codex). Resolve pending or uncertain deliveries before switching.

Use **Edit subscription** for other changes to filters and delivery settings. Saving a replacement clears the local cache and pending work to avoid delivering content under stale permissions. Create a separate grant to change the source, message ID or destination.

## Manage monitoring

Select a source or **Details** to inspect the owner, pending count and approved settings. Opening the panel starts no listener. Closing a standalone window ends monitoring owned by that window. Closing an embedded view leaves its host process running.

| Action | Effect |
|---|---|
| **Pause** and **Resume** | Suspend intake and delivery. Resume with retained work and new events. The process that resumes the subscription becomes its owner. |
| **Stop** | Release the owner and freeze pending work. With a backlog, verify or clear the retained messages before starting again. |
| **Stop all** | Stop every binding of the selected account and bot, including paused bindings and other conversations. The local panel shows this control while at least one binding is listening. Check status afterward. A conflict can interrupt the sequence. |
| **Read pending** | Inspect a batch while listening. **Mark this batch read** consumes the displayed page. This can also remove work from future automatic delivery. |
| **View history** | Request up to 20 matches using the approved [history scope](agent-integration.md#explicit-history). |
| **Clear local data** | Discard the selected binding's inbox and read receipt. The binding remains. |
| **Remove subscription** | Discard the inbox, read receipt and grant. Removing a narrow binding can restore coverage under its parent. |

Use the standalone window for recovery. If a submission is uncertain, inspect the actual conversation. Choose **Confirm delivered** only when the destination accepted the exact item. **Keep pending** permits a retry that could duplicate it. Both choices leave the binding stopped.

For frozen work, select **Verify retained messages**, review the destination and pending time range, then choose **Verify and allow restart**. Verification checks source access and compares retained bodies with current Discord snapshots. It requires Read Message History. If verification fails, check permissions and message changes before deciding whether to clear the data. Successful verification leaves the binding stopped until you choose **Start**.

## Timed collection

1. In the standalone window, select a stopped subscription with no backlog or a listening subscription. Resolve any uncertain submission first.
2. Choose **Timed collection**. Set a duration of 1 to 1,440 minutes. Set the record limit above the retained count and at or below `delivery.max_pending_messages`. Existing records and deletion markers count toward the limit.
3. Confirm **Collect without delivery**. The window takes ownership. Keep the window open even if you close the agent session.

The window shows **Collecting only**, the limits and **Stop**. During collection, pending reads, history, file downloads and automatic delivery are suspended. Reaching either limit, losing the window or stopping freezes pending work. Follow the [recovery procedure](#manage-monitoring) to restart. An agent cannot authorize timed collection. GuildRelay installs no system service and cannot wake an exited host.

## Offline checks

From the repository root, run `python -X utf8 -B tests/panel.py` with Python 3.11 or newer, Playwright and Chromium installed. Set `GUILD_RELAY_TEST_BROWSER` to a compatible browser executable if needed. These checks assemble the page from source and inject synthetic transports. They do not connect to Discord or control a live agent.

On a Windows desktop with WebView2, run `cargo test --locked --bin guild-relay local_panel_completes -- --ignored`. This additional test opens two hidden WebViews, exercises the native IPC round trip, and submits synthetic input to an isolated test handler. It does not contact a service or access saved credentials.
