# Changelog

## 0.1.0

GuildRelay connects Discord to Codex through a local desktop panel and a Codex plugin. See the [installation guide](docs/installation.md) for package selection, verification and setup.

### Upgrade from the earlier 0.1.0 build

This release replaces the archives built from commit `89c4444` under the same tag. Download both the ZIP and its matching checksum again. [Verify the source commit](docs/installation.md#verify-the-build-source) before installing. Stop monitoring, close the desktop app and [back up the encrypted database](docs/storage.md#open-a-store) before opening the new build. The database upgrade preserves existing messages and receipts. The earlier build cannot open the upgraded database.

### Added

- Follow channels, public threads, forum posts, individual messages and direct replies. Find accessible servers, channels and active public threads on demand.
- Filter events locally and route each subscription to a conversation. Send updates immediately, group them into batches or read them on demand.
- Track edits and deletions per subscription. Update pending messages in place and send corrections for messages already delivered.
- Approve subscriptions and delivery modes in a compatible Codex conversation. Discover the GuildRelay sidebar and conversation panel on hosts that display these entries.
- Insert edits and deletions into an active delivery turn. Confirm each delivery against the destination before acknowledging the revision.
- Save credentials in the system credential store and retain the encrypted inbox without automatic expiry. Clear retained records from the local panel.
- Install the bundled Codex plugin with setup and Discord skills, MCP tools and a local marketplace.

### Packages

Windows, macOS and Linux packages target x86-64 and ARM64. Each ZIP includes third-party notices and has a separate SHA-256 file. Windows executables have no publisher signature. macOS packages have no Developer ID signature or Apple notarization.
