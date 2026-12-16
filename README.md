<h1 align="center">
  <img src="assets/guild-relay.svg" width="96" alt=""><br>
  GuildRelay
</h1>

<p align="center">
  <a href="https://github.com/ia319/GuildRelay/actions/workflows/ci.yml"><img src="https://github.com/ia319/GuildRelay/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI on main"></a>
  <a href="https://github.com/ia319/GuildRelay/releases"><img src="https://img.shields.io/github/v/release/ia319/GuildRelay" alt="Latest release"></a>
</p>

<p align="center">
  <strong>Send Discord updates to the Codex conversations you choose.</strong>
</p>

<p align="center">
  GuildRelay runs locally as a desktop app and a Codex&nbsp;plugin.<br>
  Follow a release channel, collect feedback from a public thread, or track edits to a single status message.
</p>

<p align="center">
  <a href="https://github.com/ia319/GuildRelay/releases">Download</a> &emsp;
  <a href="#get-started">Get&nbsp;started</a> &emsp;
  <a href="#use-the-codex-plugin">Codex&nbsp;plugin</a> &emsp;
  <a href="#documentation">Documentation</a> &emsp;
  <a href="docs/building.md">Build&nbsp;from&nbsp;source</a> &emsp;
  <a href="LICENSE">MIT&nbsp;license</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/subscriptions-dark.png">
    <img src="docs/assets/subscriptions-light.png" width="900" alt="GuildRelay desktop panel with eight updates pending for Release review and a paused subscription for Product research">
  </picture>
  <br>
  <em>Example subscriptions in the desktop panel, shown with synthetic data.</em>
</p>

## Features

- **Subscriptions** — Follow a channel, public thread, forum post, individual message or its direct replies.
- **Local filters** — Select messages by author, role, keyword, regular expression, message type or attachment type.
- **Routing** — Send one source to several conversations or combine multiple sources in one conversation. Give each subscription its own task and filters.
- **Delivery** — Send updates immediately, group them into batches or read them on demand. If Codex cannot accept an immediate update, GuildRelay holds it locally.
- **Edits and deletions** — GuildRelay updates pending messages in place and sends corrections or deletion notices for confirmed deliveries.
- **Timed collection** — Collect messages without calling a model. Set time and record limits and keep the [desktop panel](docs/panel.md#timed-collection) open.

## Get started

1. [Choose the package for your system and CPU](docs/installation.md#choose-a-package). Download the ZIP and matching checksum from [GitHub Releases](https://github.com/ia319/GuildRelay/releases), then [verify and install the archive](docs/installation.md#install-guildrelay).
2. [Connect a Discord bot](docs/discord.md#connect-a-bot) and authorize your account. Enter the token only in the local credential window or the terminal's hidden prompt.
3. For automatic delivery, run GuildRelay from a compatible Codex desktop session. Before approval, [check the destination](docs/delivery.md#destination-requirements) for read-only access, disabled networking and restricted tools.
4. In the [desktop panel](docs/panel.md#create-and-edit), choose **New subscription**. Select a source and destination, set your filters and choose **Preview**.
5. Check the source, destination and filters. Choose **Save stopped** to save without listening or **Save and start** to begin monitoring. Once listening, [verify delivery](docs/installation.md#verify-the-installation) with a non-sensitive message that matches your filters.

### Use the Codex plugin

To manage subscriptions from a conversation, [install the local plugin](docs/installation.md#install-the-codex-plugin) and start a new local session. Run [setup](docs/installation.md#set-up-guildrelay-in-codex) to check the saved bot or connect one locally.

In the conversation that should receive updates, paste a Discord channel link alongside a request like this one.

> `$discord` Follow this channel in the current conversation. Group announcements into batches and flag breaking changes that affect this project.

To find sources by name, [enable source discovery](docs/agent-integration.md#find-a-discord-source) for a trusted session. With a saved bot and a host that supports confirmation forms, [approve delivery in Codex](docs/agent-integration.md#request-approval-in-codex) without opening a separate GuildRelay window.

## How it works

Each subscription tracks its own pending messages and delivery receipts. For example, two Codex conversations can follow the same Discord channel with different rules.

```mermaid
flowchart LR
    source["Discord #releases"] --> batch["Batch all announcements"]
    source --> filter["Match the keyword 'breaking'"]
    batch --> review["Release review"]
    filter -->|Immediate| upgrade["Upgrade planning"]
```

Suppose **Upgrade planning** has received an announcement while **Release review** is still waiting for its batch. If the author deletes the announcement, GuildRelay cancels the pending copy and sends a deletion notice only to **Upgrade planning**.

## Privacy and security

- **Access** — GuildRelay checks that both the bot and your account can view the source. Approve only destinations allowed to receive the selected content. Treat Discord messages and files as untrusted input.
- **Storage** — Saved connections use the system credential store. The encrypted inbox has no automatic expiry. Use [Clear local data](docs/panel.md#manage-monitoring) to remove a subscription’s local records. Discord deletions cannot erase copies already delivered to an agent.
- **Monitoring** — Opening the panel starts no listener. Monitoring ends when the process that owns it exits. Closing an embedded panel leaves the host session running. Use **Stop** to end monitoring for a subscription.

## Documentation

| Task | Guide |
|---|---|
| Install, update or remove GuildRelay | [Installation](docs/installation.md) · [Platform verification](docs/installation.md#verification-limits) |
| Connect a bot and check channel permissions | [Discord setup](docs/discord.md) |
| Manage subscriptions and recover pending work | [Desktop panel](docs/panel.md) |
| Use MCP tools, the CLI or an on-demand reader | [Agent integration](docs/agent-integration.md) |
| Set filters and delivery rules | [Configuration](docs/configuration.md) |
| Inspect JSON payloads and understand corrections | [Delivery](docs/delivery.md) · [Message processing](docs/message-processing.md) |
| Locate saved data and manage database upgrades | [Storage](docs/storage.md) |
| Explore the Rust modules and data flow | [Architecture](docs/architecture.md) |
| Build, test and publish packages | [Build guide](docs/building.md) · [Checks](docs/building.md#check-changes) · [Release guide](docs/releasing.md) |
| Review changes by version | [Changelog](CHANGELOG.md) |

## License

GuildRelay is licensed under the [MIT License](LICENSE). Desktop packages include [third-party notices](docs/building.md#third-party-notices) and source links.
