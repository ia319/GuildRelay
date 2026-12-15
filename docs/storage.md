# Encrypted inbox storage

Saved subscriptions share the encrypted `state.db` database. A separate system credential holds the random database key. Preserve it when rotating bot credentials. A new binding starts stopped. Its `version` protects changes from stale commands. Saved bindings and in-flight receipts survive restarts. The session-only option keeps a separate in-memory database for the window's lifetime.

| Platform | Data directory | Credential store |
|---|---|---|
| Windows | `%LOCALAPPDATA%\guild-relay` | Credential Manager, local persistence |
| macOS | `~/Library/Application Support/guild-relay` | Keychain |
| Linux | `$XDG_DATA_HOME/guild-relay` if the base path is absolute, otherwise `~/.local/share/guild-relay` | Secret Service |

The data directory also holds runtime locks and a `webview` subdirectory. On Unix, restrict directory permissions to the owner, for example with mode `0700`. GuildRelay rejects a symbolic link at this path. A session-only connection still needs access to the directory for the window and listener locks. If the credential store is unavailable, use the [panel's session-only option](panel.md#connect-and-select-a-bot). There is no plaintext fallback.

[`guild_relay::storage::Store`](../src/storage.rs) persists each recipient's message state and pending notices in SQLCipher. The caller supplies the database path, encryption key, authorized bindings, and validated observations. The store does not discover subscribers, obtain credentials, or contact a host.

## Open a store

1. Choose a file in an existing private directory. On Unix, use a path without symbolic links in any component. SQLCipher opens the database with `SQLITE_OPEN_NOFOLLOW`. Generate a random 32-byte database key and keep it separately from the file. Never use a Discord token as the key.
2. Call `Store::open(path, &key)`. The method opens the file for reading and writing, creating it if absent. It supplies the key through the SQLCipher key API, clears the temporary key representation, and checks for cipher support. The caller retains responsibility for its original key.
3. Reopen the file with the same key. If the key fails, check the selected path and key source before retrying. The library has no recovery key or automatic plaintext conversion.

The connection uses in-memory temporary storage and enables SQLite secure deletion. An immediate transaction initializes an empty store or migrates a version-one inbox to version two, adding an expiration column and indexes. Existing rows get a 24-hour lifetime at migration. Unsupported versions and nonempty version-zero databases are rejected. A wrong key or a plaintext SQLite file fails to open without replacing the file.

Stop all instances and preserve the encrypted database and matching key before upgrading. Opening the subscription catalog upgrades its database to version three. It replaces the `local` namespace on matching inbox keys with `codex` or `reader` in a single transaction. IDs, expiry, revisions and read receipts stay intact. Builds supporting only versions one and two reject a version-three store.

An unrecognized legacy address retains its original local inbox key. A protected operator can read and acknowledge a stopped, authorized on-demand inbox after resolving any frozen backlog. No automatic adapter is selected. Runtime reads check the grant version, owner and collection state under the same transaction as page selection.

## Bindings and isolation

The catalog selects subscriptions by subscriber and bot. Each `Binding` contains the host namespace, `conversation`, `subscription`, `bot_id`, `guild_id` and actual `channel_id`. For a thread, use the thread's ID. Keep these values stable across restarts. The process owner is a separate, short-lived lock identity. Library callers providing their own bindings must isolate different users and host instances.

Ingestion and acknowledgment reject blank host, conversation, or subscription names and mismatched bot, guild, or channel IDs. The caller must establish authorization separately. A stored binding records the supplied scope and grants no permission by itself.

## Read and write operations

| Operation | Result | Side effects and constraints |
|---|---|---|
| `ingest(observations)` | One [decision](message-processing.md#decisions-and-actions) per input in input order | Pass a sequence of `(&Binding, &Config, Observation)` tuples. The store processes them in one immediate transaction and commits before returning. A failed item rolls back the entire batch. |
| `pending(binding, limit)` | Up to `limit` entries, oldest pending timestamp first, with row ID as the tiebreaker | A zero limit returns an empty list. Reads leave work available. Multiple readers can see the same entry. |
| `acknowledge(binding, key, revision)` | A boolean indicating whether pending work was consumed or released | Record only confirmed receipts. A superseded receipt can update stored state even when this returns `false`. |
| `forget(binding)` | Number of deleted rows | Removes every entry for that exact binding, including pending content, confirmed revisions, and deletion markers. Other bindings remain intact. |

For fan-out, pass one tuple per recipient. For a bulk deletion, expand each affected ID into a separate delete observation and include the related work in the same call. An edit without a stored entry returns `Ignore` without creating a row. A metadata-only update can persist a new source position without adding pending work.

The runtime groups bulk deletions by target and commits each subscription separately. `Catalog::acknowledge` processes each revision in a separate store transaction, then removes the matching read page. A failure partway through can leave some revisions acknowledged. Keep external delivery outside the transaction. Coordinate senders because reading pending work does not claim it.

## Acknowledgments

Correlate the recipient, message key and revision before recording a receipt. A queue insertion or a missing reply alone does not prove receipt. The [agent `ack` operation](agent-integration.md#control-an-approved-subscription) requires the current subscription version and the exact receipt for the pending page. The following examples cover the lower-level `Store::acknowledge` method. Each starts with an unconfirmed revision 1.

| Sequence | Return value | What the next read sees |
|---|---|---|
| Confirm revision 1 while it is pending | `true` | No pending work for this key. The confirmed revision becomes 1. |
| Edit to revision 2, then receive confirmation for 1 | `false` | Revision 2 remains pending and its `replaces_revision` becomes 1. The baseline change persists across connections. |
| Delete the message, then receive confirmation for 1 | `true` | One bodyless deletion notice replacing revision 1. The discarded message body stays absent. |
| Exclude the message by filter, then receive confirmation for 1 | `true` | One bodyless retraction. If a deletion superseded the exclusion, the pending notice is a deletion. |
| Confirm a duplicate, unknown, or ineligible revision | `false` | No additional work. |

A receipt for the pending withdrawal itself consumes that notice and clears the confirmed baseline. Before the first confirmation, the entry keeps ranges of superseded eligible revisions. It preserves gaps for revisions excluded by filters. Only a matching receipt can release deferred work. Repeated edits and requalification cannot make an excluded revision eligible for acknowledgment.

## Persistence and failure handling

The `inbox` table uses the serialized binding and message ID as its primary key. The `state` blob holds a serialized `Entry`. The nullable `pending_since` column records the pending observation's receipt time in microseconds since the Unix epoch. A partial index covers pending rows. Replacing a pending notice updates its ordering timestamp.

Inbox rows expire 24 hours after insertion. Editing or acknowledging a live row preserves its original expiry. Reads skip expired rows. Opening the database and periodic runtime cleanup remove expired inbox rows. Saved settings, in-flight receipts and the separate `read_pages` table do not share this expiry. Closing the application schedules no cleanup job.

Acknowledging a creation or edit retains the snapshot for subsequent edits. Filtering or deletion discards its content but can leave ordering and receipt metadata. After a stop or lost host, [clear or verify retained pending work](panel.md#manage-monitoring) before starting again.

| Error | Caller response |
|---|---|
| `Scope` | Check the supplied binding and message key. Never redirect the observation automatically. |
| `StaleBinding` | Another controller changed the binding before the write lock was acquired. Drop the stale work. |
| `Config` | Correct [configuration validation](configuration.md#load-change-and-save) before retrying the entire failed batch. |
| `Database` | Inspect the underlying database error. Check path, key, access, and contention. A wrong key can surface as a page authentication failure. |
| `Record` | Treat the serialized state as unreadable. Preserve the database for investigation. |
| `Incompatible` | Check cipher support and the database format version. Avoid overwriting an unknown database. |

The [storage tests](../tests/storage.rs) use synthetic data and temporary databases to exercise isolation, restart, rollback, wrong-key handling, and late receipts.
