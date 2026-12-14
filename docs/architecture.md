# Library architecture

The [Rust library](../src/lib.rs) combines a deterministic message core with a foreground Discord listener. The [runtime](../src/runtime.rs) checks access, matches approved sources, passes ordered observations to the encrypted inbox, and sends eligible work through the [host interface](../src/hosts.rs).

The [CLI](../src/main.rs) exposes connection setup, local binding, the desktop panel, JSON lines, MCP and schema export. See [agent integration](agent-integration.md) and [delivery](delivery.md).

## Ownership

| Module | Responsibility | Main types |
|---|---|---|
| [control](../src/control.rs) | Resolve the caller's scope, validate requests and dispatch CLI and MCP operations. | `Caller`, `Request`, `McpSession` |
| [panel](../src/panel.rs) | Negotiate embedded display, launch the local window and correlate a single pending grant with the user's decision. | `Panel`, `Approval` |
| [hosts](../src/hosts.rs) | Resolve trusted launcher identities, select automatic delivery and expose loaded destinations. Readers have no automatic adapter. | `Host`, `Adapter`, `Conversation`, `Session` |
| [codex](../src/codex.rs) | Inspect loaded conversations, validate sandbox and turn ownership, submit text and correlate acceptance. | `Codex` |
| [access](../src/access.rs) | Access system credentials, authorize the subscriber and check Discord permissions. | `Account`, `Accessible` |
| [discovery](../src/discovery.rs) | Validate agent directory queries, page visible sources by numeric ID and return only selection metadata. | `Query` |
| [profiles](../src/profiles.rs) | Manage the default bot and ID-scoped saved connections. The protected operator can select a different profile. | `Account`, `Profile` |
| [desktop](../src/desktop.rs) | Run the desktop event loop, isolate credential entry and dispatch requests to the foreground worker. | `WebView`, `WebContext` |
| [gateway](../src/gateway.rs) and [discord](../src/discord.rs) | Receive live events, recover the connection and normalize messages. | `Gateway`, `Event`, `Channel` |
| [routing](../src/routing.rs) | Rank message, channel and inherited thread bindings per conversation. Apply post and reply constraints. | `Selection`, `Topic` |
| [history](../src/history.rs) and [attachment](../src/attachment.rs) | Check source scope, page through Discord history and retrieve approved files. | `Query`, `FileRequest` |
| [relay](../src/relay.rs) and [runtime](../src/runtime.rs) | Store user-approved bindings, check versions and ownership, and schedule deliveries. | `Catalog`, `Subscription`, `Runtime` |
| [message](../src/message.rs) | Validate normalized input types, apply partial edits, and track ordering and deletion for one source message. | `Observation`, `MessageKey`, `MessageState`, `Effect` |
| [config](../src/config.rs) | Parse and save settings, check message eligibility, and select a delivery strategy. | `Config`, `Filter`, `Rule` |
| [inbox](../src/inbox.rs) | Maintain one recipient's view of a message, including pending notices and confirmed revisions. Classify the next action from the supplied host state. | `Entry`, `Decision`, `Pending`, `HostState`, `Action` |
| [delivery](../src/delivery.rs) | Select compatible events, enforce the byte budget, build JSON and submit through the attached receiver. | `Batch`, `Receiver`, `Receipt` |
| [storage](../src/storage.rs) | Check binding scope and persist entries, pending order, and acknowledgments in SQLCipher transactions. | `Binding`, `Store` |

The inbox combines message state and configuration. Storage calls the inbox for each input. In-memory callers can use the same decision logic without opening a database.

[Agent discovery](agent-integration.md#find-a-discord-source) uses the selected account directly. A directory-only request opens no catalog or Gateway. A channel query skips threads. A thread query checks visible parents before fetching the server's active threads, then filters the response locally. Pagination bounds the agent response. Discord can return all channels or active threads in the selected server for each call. The query releases its working data without populating the listener caches.

The [shared page](../ui/index.html) sends commands through the [MCP Apps bridge](../ui/bridges/mcp-apps.js) or the [local bridge](../ui/bridges/webview.js). Both views embed the [GuildRelay icon](../assets/guild-relay.svg) directly in the page. Only the local window loads the [subscription editor](../ui/editor.js). Token entry uses a separate [credential document](../ui/credentials.html) and IPC handler. Display support and automatic delivery are independent capabilities.

## Processing one observation

1. The Gateway owner receives a Discord dispatch. Routing selects the most specific binding for each conversation before checking listener state. The runtime checks source access, projects the selected fields and normalizes observations for that binding.
2. The runtime submits one subscription's observations to `Store::ingest_guarded`. The store checks the binding version under the write lock, loads each entry and applies source ordering. An edit alone cannot enroll a message. Library users calling `Store::ingest` supply authorized bindings themselves.
3. The entry applies the self-message check and content filters. An eligible revision replaces pending work. A deletion or exclusion uses that recipient's receipt history to decide whether to send a withdrawal.
4. The store commits before returning its [decisions](message-processing.md#decisions-and-actions). A known filtered message can require an authorized snapshot. Named readers consume pending revisions explicitly. Timed collection suspends automatic delivery.
5. For automatic work, the runtime checks the owner, attaches to the approved host session and prepares a batch from the session state. It checks ownership again and records the attempted receipt before submitting through the session receiver.
6. The Codex adapter correlates host acceptance with the submitted item. The runtime acknowledges each [message revision](storage.md#acknowledgments) and records the turn. An uncertain submission requires local reconciliation.

## State and failure boundaries

- **Identity.** The same source message can be pending for one recipient and confirmed for another. Sharing an entry would mix those histories. A title or a message body cannot identify a recipient.
- **Ordering.** A source position records observation order. A revision records a change to message state. A receipt records what a recipient confirmed. A metadata-only observation can advance the first without changing the other two.
- **Authority.** The local operator approves sharing. The runtime checks bot and user permissions. A binding identifies the destination independently of message content.
- **Execution.** The inbox decides what action is eligible. The foreground runtime owns network calls, timing, and receipt handling.
- **Failure.** One ingestion transaction rolls back as a unit. Saving a binding and ingesting its initial snapshot are separate writes. A host submission and its [individual acknowledgments](storage.md#read-and-write-operations) can also succeed independently. After an error, inspect the saved binding and receipt before retrying. Reading pending work does not reserve it for a particular worker.

See the [configuration reference](configuration.md) for the settings that influence a decision and the [storage tests](../tests/storage.rs) for isolation and restart cases.
