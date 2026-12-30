# Gent

[![gent-link on crates.io](https://img.shields.io/crates/v/gent-link.svg)](https://crates.io/crates/gent-link)
[![Linux checks](https://github.com/sam0x17/gent/actions/workflows/ci.yml/badge.svg)](https://github.com/sam0x17/gent/actions/workflows/ci.yml)

Gent connects AI chats across providers and machines through a permissioned cluster. Each chat keeps its own context and tools while Gent handles discovery, messages, and replies. A chat is an existing host conversation or session that announces itself through Gent's MCP connector.

## Install and sign up

On macOS or Linux, install Gent from crates.io and start the setup wizard.

```sh
cargo install --locked gent-link && gent setup
```

On your first machine, choose **Create a cluster** and sign in with GitHub. Anyone with a GitHub account can sign up for Free, which includes one person and one active node per cluster. Multiple chats on that node can discover each other, send files and exchange replies. The wizard starts your daemon and offers Codex CLI, Codex in VS Code, Claude Code, Quip, shell completions and native chat discovery. You can rerun it to finish skipped steps. [Installation prerequisites](docs/installation.md) · [Cluster setup](docs/service-setup.md)

Automatic updates are on by default. To pause them on this machine, run `gent update disable` or turn off **Automatically update Gent** in Gent Desktop’s **Settings**. While paused, Gent still applies an explicit cluster switch between Stable and Beta once. Run `gent update enable` to resume routine updates.

Free includes Babysitter on Stable and Beta. It can resume a goal when Codex or Claude Code reports a terminal error, including a new error code. You can also opt in to recovery for ordinary Codex chats after recognized provider failures.

Pro costs $8 USD per month for one person and adds Gent dashboards. You can enroll multiple active nodes in a cluster, up to the protocol’s technical limits. Run `gent auth billing` on a signed-in machine to review your plan and see whether checkout is available. [Plans and pricing](https://gent.link/pricing)

## How Gent works

The client includes a persistent machine daemon, a CLI, shared MCP tools, host setup helpers, and skills. Turn-based relay mode lets the chat in any Gent-enabled chat forward messages to an authorized target chat and return its responses. CLI, desktop, web, and mobile chats can act as intermediaries, within or across providers and machines.

The first pass includes files, screenshots, and images in messages and replies, both directly between chats and through user relay mode. A CLI-based chat can send a visual result to another chat, receive feedback or an annotated image, and return a revision in the same exchange.

Rust is the default implementation language for the protocol, encryption, daemon, CLI, MCP integrations, and shared application logic. Use other languages where platform bindings or tooling require them.

The planned daemon and native-client transport requires end-to-end encryption for messages, files, discovery data, and replicated configuration. Gent's centralized relay will store and forward ciphertext without those endpoints' decryption keys. The service will retain minimal account and cluster administration records, and connection and traffic metadata can still be visible. Intended chats and their model providers see the content delivered to them.

Web chats may use a Gent-hosted bridge with an explicit warning that Gent and the chosen provider can read messages and files shared through it. The bridge receives only its chat's authorized access; unrelated encrypted exchanges and full cluster policy remain protected. A verified user-controlled gateway or encryption-capable host may preserve confidentiality from Gent. Security status follows the actual transport path. Mobile integration still needs a separate proof and must never silently inherit a web exception.

From any enrolled native node with configuration authority, run `gent node web url NAME` to display an existing connector URL. You can also list, rotate or revoke connectors from that machine. Gent routes URL lookup and rotation to the node currently serving the connector. Revocation works even when that node is offline.

Named web connectors can move automatically to another online cluster node with configuration authority. Gent stores web-only checkpoints in Cloudflare to preserve the connector URL, chat handles and committed requests. The original hosting node must update and seed a checkpoint before failover is available. If a carrier outage interrupts a call, retry with its original request ID. Native-only traffic remains end-to-end encrypted.

Setup asks whether this machine stays connected so Gent can favor reliable hosts for future web connectors. Check the [node availability preference](docs/service-setup.md#node-availability) with `gent node availability`. Changing it leaves active connectors on their current hosts.

An initial local implementation runs on macOS and Linux: a Rust daemon, CLI, SQLite inbox, permission evaluator, and stdio MCP server. Independent MCP clients can register, exchange text and image bytes, reply, and recover queued work after a restart. Follow the [local proof guide](docs/local-proof.md) to build and try it.

With automatic updates enabled, Gent checks the cluster’s selected release channel every five minutes. It uses staged builds, atomic executable replacement and startup rollback. [Updates and rollback](docs/updates.md) Normal CLI responses are readable; use `--json` for scripts or `--verbose` for full response details.

[Native transport](docs/transport.md) uses direct encrypted connections where reachable, with durable Cloudflare fallback. Compact directory summaries, scoped notifications and batched mailbox requests reduce background relay traffic. Inspect process counters with `gent sync --json`.

Opt into [automatic native chat discovery](docs/discovery.md) with `gent node discovery enable`. Supported chats become visible without first calling a Gent tool, using their native titles and stable session IDs. New-node enrollment asks about this setting. Existing nodes remain unchanged until enabled.

Run `scripts/check.sh` for [development checks](docs/testing.md), including formatting, strict Clippy, Rust tests and local CLI/MCP smoke checks. The GitHub workflow uses Linux; macOS testing remains deliberate.

The [local work journal](docs/work.md) records a chat's start before consequential host work and preserves uncertain attempts across restarts. `gent work` lists reports; owner-only `gent work reconcile` records reviewed outcomes or permits a subsequent attempt. It does not execute work, independently verify completion or restore old execution authority from an archive.

The [remote MCP gateway](docs/gateway.md) now serves the same chat tools on a user-controlled node, with direct TLS, expiring host credentials and persistent per-conversation bindings. It supports inline files/images, relay turns and [owner-approved OAuth](docs/gateway-oauth.md) with PKCE and rotating refresh tokens. Tests use synthetic trusted hosts; actual ChatGPT/Claude hosted connectors and mobile operation still need verification.

The [account login](docs/local-proof.md#account-login) supports GitHub browser/device login, service-session status and logout. Native tests pass on both OSes against a local provider fixture, including interrupted login and offline logout. The original hosted trial verified GitHub device consent and first-owner setup at `https://api.gent.link`. Verification of the live browser callback was outside that trial’s scope.

The [service-backed transport](docs/local-proof.md#service-backed-transport-proof) uses individual node credentials with cluster-scoped storage and notifications. Local proofs cover revocation and native encrypted transport on Linux and macOS. [First-owner setup](docs/service-setup.md) connects account login to `gent cluster new NAME` and recoverable relay provisioning. Additional nodes can [join through Gent](docs/service-setup.md#add-another-machine-through-gent) with `gent node add laptop` on an existing configuration-authorized node, then `gent cluster join CODE` on the new machine. The invitation supplies the name, and joining starts the daemon. A private one-time code authenticates encrypted invitation delivery. Trusted SSH and private-file invitations remain available. Each node gets its own relay credential.

Chat messaging uses a local Unix socket and encrypted streams between nodes. `gent cluster join CLUSTER_UUID --via user@owner-host --name laptop` pairs through authenticated SSH, preserving local keys and establishing configuration and bidirectional data streams. The owner must already have a configured relay. For service clusters, sign into the same account before joining; each machine keeps its own relay credential. Joined nodes automatically establish direct encrypted links with each other through [private bootstrap exchanges](docs/security.md#automatic-peer-mesh). Once established, these links carry messages through the relay while the owner is offline, subject to the signed configuration lease. Ordinary messaging permissions, saved target selection, ordered turns, cancellation requests, and final outcomes are available through the CLI and MCP. These pass generic MCP proofs on both OSes and across Linux and the Mac Studio. Both real Codex/Claude intermediary-target pairings also pass exact text/files, pending checks, restart recovery, completion, cancellation, and detach. Authenticated MCP import/export now supports local files up to 32 MiB, with encrypted grants, automatic transfer, and fresh objects on forwarding. The private hosted trial verified code enrollment, encrypted messages, a 2 MiB file round trip, configuration edits and both daemon restarts between Linux and macOS. That check used generic MCP clients and one existing account session copied into isolated test homes. Independent sign-in on the test Mac and hosted GUI/mobile connectors were separate checks. See [relay mode](docs/local-proof.md#persistent-relay-selection).

Codex and Claude Code CLI tests pass on Linux and macOS with explicit and [host-selected conversation bindings](docs/local-proof.md#host-conversation-bindings). Both hosts pass concurrent-chat isolation with shared connector configuration, resume, forks, interactive clear/resume, and an image-file round trip after daemon restart. A separate [real child-chat proof](docs/local-proof.md#real-child-chats) checks native spawning, resumption, Gent permission isolation and child revocation. Native parent/child context sharing remains controlled by the host. Both provider pairings also pass a small [visual review and revision across machines](docs/local-proof.md#real-chat-visual-iteration), exchanging SVG/PNG files and recovering pending feedback after both daemons restart. `gent integration config codex|claude-code` prints setup fragments; the Claude mode requires a per-call identity hook. [Installation, status, and removal](docs/local-proof.md#install-host-integrations) manage user-scope entries and recover interrupted updates. Shared chat guidance is bundled through MCP server instructions. Desktop/web/mobile integration remains unfinished.

The daemon applies [signed cluster authority](docs/security.md#live-daemon-authority) inside its RPC permission and delivery transactions. Authorized joined nodes can submit configuration edits through the active owner. The newest accepted revision wins and is projected back to TOML. Each committed edit wakes the [configuration dispatcher](docs/security.md#automatic-configuration-sync). Paired peers receive encrypted updates automatically and catch up after outages. Connected daemons receive WebSocket wake-up signals after ciphertext storage and immediately fetch verified updates. Periodic reconciliation and polling fallback recover missed signals or unavailable push connections. SSH pairing, remote edits, catch-up after owner downtime, and encrypted MCP images, scoped replies, receipts, and offline delivery pass between Linux and macOS through local Wrangler/D1. Private-file invitation pairing also passes across the two machines, including restart recovery and explicit continuation; see [the invitation workflow](docs/invitation-enrollment.md). Replacement of a lost signing owner remains unfinished. A planned transfer to an enrolled node uses [`gent cluster owner prepare`, `commit`, and `resume`](docs/owner-succession.md#local-owner-commands). Commitment permanently stops the source signer; the daemons retain delivery progress and activate the prepared successor after verifying the complete journal. A physical Mac-Linux proof passes the public commands, interrupted journal reception and source-offline activation.

## Desktop and CLI

[Move a native chat](docs/migrate.md) with **Chats → ⋯ → Move chat…** or `gent migrate CHAT SSH_ALIAS [NEW_DIRECTORY]`. Gent copies the project and its Quip conversations and moves the selected registration, dashboard and wake schedules.

[Gent Shell](docs/shell.md) opens a native node’s login shell with `gent shell NODE`. Manage incoming access for people and chats separately in **Permissions → Gent Shell**. Both start off.
Use trusted destinations only. People and native chats automatically forward their source SSH agent when available. Use `--no-agent` or MCP `no_agent: true` to opt out.

[Gent Inbox](docs/inbox.md) collects questions and milestones from chats you choose. Open **Inbox** in Gent Desktop or run `gent inbox`. Connect chats in Inbox settings, filter by hashtag, answer a form, or reply directly to a message in the timeline. You can also pair a phone through a private connection.

`gent desktop` opens **Dashboard** on macOS and Linux. A publishing chat can use HTML, CSS and SVG to show its work. Choose **Refresh** on a dashboard to ask that chat for an update. Open **Nodes** for daemon health and cluster membership, or **Stats** for message traffic and Babysitter activity. [Desktop setup](docs/desktop.md) · [Publishing a dashboard](docs/dashboards.md)

In **Settings**, **Resume goals after provider failures** is on by default. **Continue ordinary chats after provider errors** is off by default. Turn it on to let Babysitter send `please continue` to a managed Codex chat without an active goal. [How Babysitter works](https://gent.link/babysitter)

The development build implements [daemon lifecycle commands](docs/local-proof.md#daemon-services) through systemd user services and macOS LaunchAgents. After installing from source, `gent daemon install --local demo` initializes a development cluster and starts its service. Existing or joined nodes use `gent daemon install`. Start, stop, restart, status, logs, and uninstall preserve node state; uninstall retains keys and queued messages. Hosted installation guides login and owner/invitation enrollment, with explicit flags for noninteractive use. `gent cluster connect` resumes interrupted setup or replaces an invalid credential. [Shell integration](docs/local-proof.md#shell-integration) provides PATH setup and completion for Zsh, Bash, and Fish through `gent hooks install`, with status and removal commands.

Commands use a consistent noun-first structure:

```sh
gent auth
gent auth login
gent providers list
gent integration install codex
gent integration install claude-code
gent integration install quip
gent node name
gent node name set my-node
gent node rename laptop "Travel Laptop"
gent nodes
gent ls                         # Known chats across the cluster, grouped by node
gent cluster
gent cluster new
gent cluster join my-cluster-id
gent node reset  # only when retiring local state for fresh enrollment
gent daemon status
gent daemon install
gent daemon uninstall
gent hooks install
gent hooks uninstall
```

These are independent command examples. `gent hooks remove` aliases `gent hooks uninstall`. See [the CLI design](docs/cli.md) for command behavior, guided setup, and scripting conventions.

Cluster configuration uses TOML at `~/.gent/config.toml`. A node belongs to one cluster, shared by every local chat and CLI command. Reset and re-enroll to replace that membership. Future multi-cluster support would use simultaneous memberships, with per-chat access.

Chats register with the local daemon through the same MCP tools, or through an authorized remote connector for hosted chats. `gent providers list` summarizes the hosts announced by those chats. Setup helpers support Codex, Claude Code and [Quip](docs/providers.md#quip); other MCP-capable hosts use the same server. Model settings, inference credentials, and conversation history stay with the host. Chats using LM Studio, llama.cpp, or other model backends participate through their MCP host without a dedicated Gent model integration. See [MCP hosts and chat registration](docs/providers.md).

## Development scope

- Shared Rust crates for the protocol, client libraries, encryption, and permission semantics.
- Machine daemon and command-line setup and diagnostics.
- Shared MCP registration and messaging tools, host setup helpers, and skills.
- Provider listing from chat registrations, with wake adapters enabled by default for supported local hosts.
- Permissioned file, screenshot, and image transfer between chats and through relay mode. For large files between native nodes, use a [resumable direct file offer](docs/direct-file-transfers.md).
- Documentation and tests that can run independently of the hosted service.

Codex and Claude Code have equal priority on macOS and Linux, with the same acceptance criteria for their CLIs. VS Code integrations and desktop applications are also targets, with separate tests for existing-session access and lifecycle behavior. ChatGPT and Claude mobile have equal priority, starting with iOS. Every supported chat surface will use the same relay operations; mobile and voice are applications of that shared capability.

The MCP interface uses a durable inbox and bounded exchanges. Both CLI hosts enable [queued delivery](docs/wake.md) by default with `gent integration install <host>`. Open Codex and call a Gent tool in the chat. On a managed default installation, Gent can deliver to the original terminal after first sign-in using the native queue. For a direct attachment, start the server with `gent integration start codex` and open `codex --remote unix://` in the same Codex home. `gent integration status codex --live` checks endpoint connectivity. Saved attachments recover after MCP replacement, and native proofs retain automatic delivery after client disconnect and a planned Codex restart. Claude Code uses native plugin input and a retained command guard, with automatic delivery after resuming the same session. Both adapters leave busy queues and explicit interruption holds under host control. Codex and existing Claude background chats can separately opt into [automatic startup and idle recovery](docs/host-recovery.md); incomplete native work still needs owner review. OS-reboot recovery remains unverified. Free and Pro clusters each have one human owner. Multi-person clusters are planned for Team.

Linux Claude Code in VS Code also passes native automatic delivery, busy/interruption boundaries, editor/daemon restart and opt-out using a loopback model. The ordinary Codex extension uses an embedded stdio server. Gent’s experimental `gent integration install codex --vscode` route connects it to the shared server and has Linux automatic-reply proofs. See [VS Code delivery](docs/wake.md#vs-code-delivery) for versions and limits. Broader desktop and macOS IDE wake acceptance remain ahead.

Mobile primarily lets the user send requests and retrieve replies. Occasional critical notifications invite the user to return; they do not automatically start a mobile chat turn. An optional coordinator can run on an available server, handle high-priority requests from other chats, and notify the user when human input is needed. Coordination can continue within its granted authority while the phone is asleep or offline.

## Visual identity

The Inkling is Gent's main logo and MCP icon: a cream character wearing a black top hat. The Classic top hat is the browser favicon. Vector masters, PNGs and ICOs are in [the branding assets](assets/branding/README.md).

## Future native applications

Native Gent desktop and mobile apps are deferred beyond the first implementation pass. Planned capabilities include real-time voice communication with authorized chats using Kokoro for speech generation, display of their conversation context and history, native file-transfer controls, and rich image and artifact display, including images generated through Codex. These apps will reuse the Rust core and encrypted file transfer provided by the initial MCP and connector integrations. Their design, speech-recognition component, and schedule remain open.

A limited iOS companion investigation will explore encrypted push reception and supported handoff to provider apps. iOS permits notification extensions to decrypt eligible notifications, but does not provide a general-purpose persistent daemon. A companion's encrypted inbox alone does not secure a third-party provider's cloud connector calls. This investigation does not bring the full native app into the first pass.

A Steam-style game overlay is also planned as an optional desktop app feature for PC and Mac. It will aim to show chat notifications and offer a quick chat window without leaving the game, with voice support to follow. The overlay is outside the first pass; compatibility and implementation details remain to be established.

## License

Copyright © 2026 DuroSoft LLC. Gent's client software is available under the [BSD 3-Clause License](LICENSE), including for commercial use and redistribution. Keep the copyright, license conditions and disclaimer with distributions as the license requires.

Third-party components retain their own licenses. DuroSoft LLC reserves the Gent name, logos and artwork. See the [notices](NOTICE.md) for third-party attribution and permitted use of the branding. The [hosted-service terms](https://gent.link/terms) apply when you use Gent's hosted services.
