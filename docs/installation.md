# Installation

Use the desktop panel on its own or install GuildRelay in Codex. A prebuilt ZIP includes the executable, local marketplace, setup skill and `$discord` skill. You can install it without Rust or Python.

## Choose a package

Open [GuildRelay releases](https://github.com/ia319/GuildRelay/releases) and review the [changelog](../CHANGELOG.md). Under **Assets**, download the ZIP for your platform and the file with the same name plus `.sha256`. If no binary release is available, [build a local package](building.md#build-the-local-package).

| System | Intel or AMD 64-bit | ARM64 |
|---|---|---|
| Windows | `windows-x86_64.zip` | `windows-aarch64.zip` |
| macOS | `macos-x86_64.zip` | `macos-aarch64.zip` (Apple silicon) |
| Linux | `linux-x86_64.zip` | `linux-aarch64.zip` |

The table shows filename endings. Check **Settings → System → About → System type** on Windows or **About This Mac** on macOS. On Linux, run `uname -m`. The Linux packages target glibc and use the system libraries below.

## System requirements

| Platform | Desktop runtime | Saved credentials |
|---|---|---|
| Windows | Microsoft Edge WebView2 Runtime | Credential Manager |
| macOS | WKWebView | Keychain |
| Linux | GTK 3, WebKitGTK 4.1 and the system D-Bus library in a graphical session | Secret Service |

For automatic delivery, open the plugin from a running Codex desktop session with [compatible desktop tools](delivery.md#destination-requirements). Verify the destination's restrictions before approving. A standalone panel launched outside Codex can manage subscriptions and read on demand. A [named reader](agent-integration.md#run-an-agent-session) also supports on-demand access.

## Install GuildRelay

1. Keep the ZIP and checksum file together. Check the release notes for Windows signing and macOS notarization status. Local builds are unsigned by default.
2. In the directory containing both files, run the checksum command for your platform below. Replace the example version and architecture with the ones in your filename. On Windows, compare the hash with the first value in the `.sha256` file, ignoring letter case. On macOS and Linux, expect `OK` for the archive. Stop if verification fails. A checksum alone cannot establish who built the archive.
3. For public releases with a GitHub attestation, [verify the build source](#verify-the-build-source). Stop if the attestation fails or the signing status differs from what you expect.
4. Extract the ZIP into a private directory. Keep the launcher, `.agents` and `plugins` together. Preserve the hidden `plugins/guild-relay/.codex-plugin` directory. This directory is the marketplace root.
5. Open a terminal in the marketplace root and run the launcher for your platform. Opening the panel starts no listener.

| Platform and shell | Verify the archive | Open the panel |
|---|---|---|
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 .\GuildRelay-0.1.0-windows-x86_64.zip` | `.\GuildRelay.cmd` |
| macOS shell | `shasum -a 256 -c GuildRelay-0.1.0-macos-aarch64.zip.sha256` | `./GuildRelay.command` |
| Linux shell | `sha256sum --check GuildRelay-0.1.0-linux-x86_64.zip.sha256` | `./GuildRelay.sh` |

Follow [Discord setup](discord.md#connect-a-bot) to connect a bot. For standalone use, [create a subscription](panel.md#create-and-edit). For agent use, save the connection in the system credential store. A session-only connection belongs to the local window. Keep tokens out of chat. Treat Discord content as untrusted data and approve only destinations authorized to receive it.

### Verify the build source

Run the GitHub CLI from the download directory. Replace the example filename and tag with the package and version you selected. Run `gh api repos/ia319/GuildRelay/commits/v0.1.0 --jq .sha` for that tag. Substitute the full commit ID for `COMMIT_SHA` below. Checking the commit distinguishes builds that share a filename and tag.

```sh
gh attestation verify GuildRelay-0.1.0-windows-x86_64.zip --repo ia319/GuildRelay --signer-workflow ia319/GuildRelay/.github/workflows/release.yml --source-ref refs/tags/v0.1.0 --source-digest COMMIT_SHA --deny-self-hosted-runners
```

## Install the Codex plugin

Use a Codex CLI with the `plugin` and `plugin marketplace` commands. Run the following steps in PowerShell or a Unix shell from the marketplace root. The marketplace root contains `.agents/plugins/marketplace.json` and `plugins/`. Keep the directory available for future installations.

1. Run `codex plugin marketplace add .` to register the local marketplace.
2. Run `codex plugin list --marketplace guild-relay-local --available --json`. Check that `guild-relay@guild-relay-local` appears and points to the intended directory.
3. Run `codex plugin add guild-relay@guild-relay-local` to install the plugin. Codex uses a cached copy of the plugin.
4. Start a new local session. Codex supplies [the current conversation ID](agent-integration.md#run-an-agent-session) when it calls the plugin. Enable [source discovery](agent-integration.md#find-a-discord-source) only for a session allowed to see Discord server and channel names.

See the [Codex marketplace guide](https://developers.openai.com/plugins/build/plugins#add-a-marketplace-from-the-cli) for marketplace management.

## Set up GuildRelay in Codex

1. Choose **Set up GuildRelay** when the host offers setup after installation. If the host has no setup entry, ask GuildRelay to help connect a Discord bot in a local conversation.
2. Check the bot name and ID. If no bot is connected, ask GuildRelay to open the local panel and [connect a bot](panel.md#connect-and-select-a-bot). Select **Save in the system credential store** for agent access. Return to the conversation after Discord authorization and ask GuildRelay to check the connection again.
3. For a first subscription, open the conversation that should receive updates. Setup can open in a different conversation. Provide a channel, public thread or message link and ask for a preview.
4. Review the source, destination, delivery mode and permissions. Ask GuildRelay to [request approval in Codex](agent-integration.md#request-approval-in-codex). If you asked to start immediately, the confirmation includes that action.

You can finish after the connection check. Setup alone starts no listener. A saved connection can be reused without entering the token again.

## Verify the installation

- **Desktop panel** — Check that the panel shows the connection prompt or the expected bot. Review the [monitoring status](panel.md#manage-monitoring) before starting a listener.
- **Codex plugin** — Run `codex plugin list --marketplace guild-relay-local --json` and check that `guild-relay` is installed and enabled. In a new session, ask `$discord list my subscriptions`. A connected session with no subscriptions returns an empty list.
- **Sidebar** — Look for **GuildRelay** in the desktop sidebar and in a conversation's side panel. If the host omits either entry, use the [panel command](panel.md) and check the [installed version](#refresh-the-local-plugin).
- **Automatic delivery** — After [creating a subscription](panel.md#create-and-edit), check that the intended conversation receives a non-sensitive test message matching the filters. Allow for the [delivery interval and conversation state](delivery.md#timing-and-busy-conversations).

### Verification limits

| Platform | Verified scope |
|---|---|
| Windows x64 | Local archive checks, MCP launch, Codex CLI installation and upgrade in an isolated profile, host discovery of both panel entrypoints, tools and setup skill, and a separate WebView2 test with synthetic input. Desktop sidebar visibility requires a separate visual check. |
| Linux | Dependency resolution and notice generation for both CPU architectures. |
| macOS | Dependency resolution and notice generation for both CPU architectures. |

The table describes local checks. See [CI runs](https://github.com/ia319/GuildRelay/actions/workflows/ci.yml) for native build and package checks on all six targets. The offline checks do not exercise a real Discord account, installation in Codex desktop or live delivery to Codex. Check the release notes for signing and notarization status.

## Update GuildRelay

1. Stop monitoring and close GuildRelay instances. Back up the [encrypted database](storage.md) and preserve its matching key in the system credential store. Opening a saved profile disables automatic expiry for remaining inbox records. Review pending work before restarting.
2. Verify the new archive and extract it into a separate directory. Keep the previous package and saved connection until verification succeeds.
3. For a Codex installation, follow the applicable update procedure below. For standalone use, open the new launcher.
4. Check the panel and any installed plugin before restarting monitoring. [Verify delivery](#verify-the-installation) after restarting. If a profile fails to open, preserve the data and key. Replacing the executable alone cannot undo a database upgrade.

### Refresh the local plugin

| Marketplace location | Action |
|---|---|
| Same registered path | Replace the marketplace contents with the verified package, then run `codex plugin add guild-relay@guild-relay-local` again to refresh the cached copy. |
| Different directory | [Remove the old plugin and registration](#remove-the-codex-plugin), then [install from the new root](#install-the-codex-plugin). The marketplace name can point to only one local source at a time. |

Check the installed version with `codex plugin list --marketplace guild-relay-local --json`. If the cached version is stale, reinstall from the verified directory. If the version is correct but the sidebar still shows the previous state, finish active work and [restart the desktop app](https://developers.openai.com/plugins/build/plugins#install-a-local-plugin-manually). Check the sidebar again. Keep the saved Discord credentials.

## Uninstall GuildRelay

1. In the local panel, select **Stop all** if any subscription is listening. Check each subscription for the selected account and bot. [Resolve uncertain receipts](panel.md#manage-monitoring) against the actual destination. Repeat for each bot.
2. To remove saved credentials, choose **Settings** and **Forget connection** for each bot. For an in-memory session, choose **Disconnect session**. Revoke user authorization separately in Discord and remove the bot from servers that no longer need it.
3. Close the panel and any agent sessions using GuildRelay. If you installed the plugin, [remove it from Codex](#remove-the-codex-plugin).
4. Remove the extracted package when no longer needed. Review the [per-user data directory](storage.md) separately. Removing the package leaves saved credentials and encrypted data intact. Losing the database key prevents recovery. Local cleanup cannot remove copies already received by other systems.

### Remove the Codex plugin

1. Run `codex plugin remove guild-relay@guild-relay-local` to uninstall the cached plugin.
2. Run `codex plugin marketplace remove guild-relay-local` to unregister the local source.

## Troubleshooting

| Symptom | Check |
|---|---|
| The panel cannot open | Check the [desktop runtime](#system-requirements). On macOS and Linux, verify that the launcher and `plugins/guild-relay/bin/guild-relay` have execute permission. |
| Codex cannot find GuildRelay | Check that the registered root contains `.agents/plugins/marketplace.json` and `plugins/guild-relay/plugin.json`. Register the directory containing both paths. |
| No connection | Review the [bot setup and OAuth callback](discord.md#connection-problems). Restore credential store access or use session-only mode for standalone work. |
| A server, channel or post is absent | Check bot installation and permissions for both identities. Paste a public thread link if the thread is missing from the active list. |
| No conversation selected | Check that the host supplies [MCP thread metadata](agent-integration.md#run-an-agent-session) or select the destination in the local panel. Never infer identity from a display name. |
| A stale version is rejected | Refresh status. Check the current subscription and state before issuing another command. |
| Delivery is blocked | Check the [delivery requirements](delivery.md), owner, access and backlog. Reconcile any uncertain receipt before retrying. |
