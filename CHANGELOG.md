# Changelog

## 0.1.0

GuildRelay connects Discord to Codex through a local desktop panel and a Codex plugin. See the [installation guide](docs/installation.md) for package selection, verification and setup.

### Upgrade from an earlier 0.1.0 build

This release replaces the archives built from `e8bf789` and `89c4444` under the same tag. The version and filenames are unchanged. The checksums differ.

1. Download the ZIP and its matching checksum again. [Verify the source commit](docs/installation.md#verify-the-build-source) against the commit in the release notes.
2. Stop monitoring, close GuildRelay and [back up the encrypted database](docs/storage.md#open-a-store). Keep its key in the system credential store. Upgrading from `89c4444` preserves existing messages and receipts but changes the database format. That build cannot open the upgraded database.
3. [Refresh the local plugin](docs/installation.md#refresh-the-local-plugin) and restart Codex. Open **GuildRelay** in the sidebar and check that the selected subscription's channel appears above its delivery controls.

### Added

- Follow channels, public threads, forum posts, individual messages and direct replies. Find accessible servers, channels and active public threads on demand.
- Filter events locally and route each subscription to a conversation. Send updates immediately, group them into batches or read them on demand.
- Track edits and deletions per subscription. Update pending messages in place and send corrections for messages already delivered.
- Create a subscription for another Codex conversation by link. Manage subscriptions for the selected bot directly in the [sidebar](docs/panel.md) or [approve agent requests](docs/agent-integration.md#manage-across-conversations) in chat. Message reads stay with the receiving conversation.
- Edit filters and ordered delivery rules, review changes before saving and reuse settings for a different channel or conversation.
- Check delivery without sending a test message. Verify retained messages and resolve uncertain deliveries before restarting.
- Insert edits and deletions into an active delivery turn. Confirm each delivery against the destination before acknowledging the revision.
- Save credentials in the system credential store and retain the encrypted inbox without automatic expiry. Choose a saved bot per conversation or sidebar view.
- Install the bundled Codex plugin with setup and Discord skills, MCP tools and a local marketplace.

### Fixed

- Preserve the inbox when editing a stopped subscription. Reject changes that would discard pending messages.
- Commit all revisions in a delivery receipt together. Keep newer edits pending when an earlier revision is acknowledged.
- Continue stopping other reviewed subscriptions when one has changed since confirmation.

### Packages

Windows, macOS and Linux packages target x86-64 and ARM64. Each ZIP includes third-party notices and has a separate SHA-256 file. Windows executables have no publisher signature. macOS packages have no Developer ID signature or Apple notarization.
