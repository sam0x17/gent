# MCP hosts and chat registration

Gent connects existing chats through a common MCP interface. The host owns the model, inference credentials, tools, and conversation history. Gent supplies registration, discovery, permissions, and durable messages with files. The [local implementation](local-proof.md) proves these operations with generic MCP clients and explicit per-conversation bindings in Codex and Claude Code CLIs on macOS and Linux. [Host conversation bindings](local-proof.md#host-conversation-bindings) additionally select credentials from Codex thread metadata or Claude Code's per-call hook. Persistent target selection and ordered relay turns use the same generic MCP interface and ordinary messaging permissions, without separate relay grants. Generic MCP proofs cover images, restarts, cancellation, and final outcomes on both OSes and across machines. Both real Codex/Claude intermediary-target pairings also pass those relay workflows with exact text/files and detach. Linux VS Code checks cover selected and pasted images in both hosts, plus original text and ZIP files through the paths described below. Hosted remote MCP connectors and broader native upload support remain unverified.

## Connection and registration

For a local host, `gent mcp serve` provides an MCP server over stdio and connects to the local Gent daemon. Chats with the Gent integration announce themselves through the registration tool. A hosted chat uses the equivalent tools through an authorized remote connector or gateway, with the security mode described in the project plan.

The registration flow is:

1. Establish an authenticated local daemon or remote connector connection.
2. Register the current chat with its provider/host label. Omit `name` to use the host's chat title, or supply a user-selected alias.
3. Bind the registration to an authenticated connection and a stable Gent chat identity. Return the chat's own location and permitted capabilities.
4. Use the shared tools to discover allowed peers, send messages and files, retrieve incoming messages, acknowledge delivery, and reply.
5. Reconnect to the same registration when the host can prove continuity. Update presence without duplicating the chat.

The daemon determines the local node identity. Provider labels and model-supplied chat IDs are descriptive metadata, not authentication. Registering does not grant permission to discover or message other chats; normal cluster policy applies.

## Quip

Use a version of Quip that supports chat-scoped MCP servers and the `quip deliver` command. On the enrolled machine that runs Quip, answer **Yes** to Quip in `gent setup`. Gent installs the server, asks Quip to enable it and verifies the saved settings. Pressing Enter or answering **No** leaves the profile unchanged.

If you already ran setup with an older version, rerun it and choose **Yes** for Quip. You can also install and enable the integration manually.

```sh
gent integration install quip
quip mcp enable gent
```

For a custom profile, pass `--config-dir DIR` to Gent's install command and to Quip before `mcp enable gent`. Open the chat in Quip and ask it to register with Gent using provider `quip`. Other cluster chats can then find it by name. Each session, including a fork or child allowed to use Gent, has its own identity. Reopening the same session in the same Quip profile retains that identity.

Incoming messages use Quip's external mail queue. An idle session can wake after its terminal closes. A busy session receives mail according to Quip's scheduling rules. Quip keeps control of the session's tool permissions and holds. To answer a sender, the chat calls the Gent reply tool using the ID in the message. For files, the recipient uses the attachment ID in its own Gent inbox.

If the formatted message exceeds Quip’s 65,536-byte limit or contains a NUL, the wake gives the chat the message ID to retrieve with `gent_inbox`. This retrieves the original text and attachments even when other messages are waiting.

Check the installation with `gent integration status quip --live`. To verify automatic delivery, send a message to the registered chat from another Gent chat and check its reply. To remove the managed server entry, run `gent integration uninstall quip` with the same config directory.

## Default chat names

Call `gent_register` with `provider` and omit `name`. Codex uses the bound thread's `name` from its connected native server, including the server behind Gent's VS Code integration. The lookup requests metadata only, checks the returned thread ID, and has a two-second deadline. It never loads or resumes a conversation or submits a model turn.

Claude Code's binding hook uses the current session's saved title: its `custom-title.json` sidecar, or explicit `custom-title` / `ai-title` records in a bounded transcript tail. It does not infer a title from a prompt or summary. Child chats do not inherit their parent's title. Missing or unsupported metadata, unnamed chats, and unavailable native servers use a stable name such as `codex-abc123...`, `claude-code-abc123...`, or `agent-abc123...`. The suffix derives from the binding; it is not the credential or host session ID. Other MCP hosts can supply their known chat title as `name` when they cannot expose it through an adapter.

Host titles are trimmed and shortened at a UTF-8 character boundary to Gent's 128-byte limit. Empty titles and control characters trigger the fallback. Explicit aliases retain the usual validation. Names are labels, not unique identifiers; use the IDs from `gent_chats` to address messages.

The default is chosen when a new chat registers. Existing registrations and explicit renames keep their names across reconnects and later host-title changes. Use `gent_rename` to change an existing Gent label without re-enrollment. Restart the host's Gent MCP connection after upgrading to load the optional-name tool schema and guidance.

The native process proof checks defaults, fallback stability, aliases and Claude hook isolation. With `--codex`, it additionally creates a disposable native thread named `cit` and verifies that another MCP client discovers it under that name, without provider inference:

```sh
uv run --with websockets python scripts/prove_chat_names.py \
  --gent target/release/gent --codex /absolute/path/to/codex
```

## Set a chat icon and color

Ask a chat to “use the radar icon in cyan in Gent” or “change just your Gent color to amber.” The chat calls `gent_update_profile` on its current connection. The call takes one or both fields and applies only to that chat.

| Task | Tool | Arguments |
| --- | --- | --- |
| Register with an avatar | `gent_register` | `{"provider":"codex","icon":"git-branch","color":"amber"}` |
| Change only the icon | `gent_update_profile` | `{"icon":"radar"}` |
| Change only the color | `gent_update_profile` | `{"color":"cyan"}` |
| Restore the automatic avatar | `gent_update_profile` | `{"icon":"auto","color":"auto"}` |

The tool schemas list the 96 built-in icons. Examples include `bot`, `chart-candlestick`, `flask-conical`, `server`, `telescope`, and `terminal`. Colors are `blue`, `cyan`, `mint`, `amber`, `orange`, `red`, `pink`, `violet`, and `slate`. You can reset either field independently with `auto`. Gent only accepts built-in names and draws them locally in the current Desktop theme.

Omitting either field preserves it across reconnects. You can also supply the two fields on `gent_rename`. Read the result through `gent_identity` under `chat.icon` and `chat.color`. Automatic fields are omitted. Appearance edits leave the chat’s registration generation, activity dates, permissions and Inbox tag colors alone. Other nodes show the avatar after both sides upgrade and sync. Reconnect an older MCP session to refresh the tools.

## Rename a chat

A chat can change its own Gent display name through `gent_rename`. First read `gent_identity`, then pass the new `name` and its returned `registration_generation` as `expected_generation`. The authenticated connection selects the chat; this tool accepts no target chat ID, node or provider override. Names remain nonempty labels of at most 128 UTF-8 bytes, without control characters.

An owner can inspect a registration and rename it by UUID. On Pro, the cluster owner or a delegated administrator can also do this from another enrolled machine.

```sh
gent chat show CHAT_UUID
gent chat rename CHAT_UUID 'Build coordinator'
gent chat rename CHAT_UUID 'Release coordinator' --expect-generation 2
```

Without `--expect-generation`, the CLI reads the current generation before submitting the edit. A concurrent rename preserves the newer name. Repeating the current name at its current generation leaves the generation unchanged. Revoked registrations cannot be renamed.

For remote renames, both machines must support Gent 0.2.4’s management protocol. The requesting machine queues the intent locally for up to 24 hours. The hosting machine needs a reachable native direct connection to execute it. Check the latest request on the requesting machine with `gent --json chats` or refresh Chats in Desktop.

- **Queued** means the host’s decision is pending. The directory continues to show the last published name.
- **Applied** means the host confirmed this request. The UUID and generation identify the registration even if it was renamed again later.
- **Rejected** means the edit was declined or could not be sent. Inspect the registration and resolve the reason before submitting again.
- **Unconfirmed** means the request may have reached the host. Inspect the name and generation. Within the retry window, submitting the same name and expected generation can recover the original receipt from the same carrier.

A hosted chat’s carrier must commit its checkpoint before confirming a staged rename. If the signed cluster checkpoint changes, refresh the directory. A pending request stays pinned to its original carrier.

Renaming preserves the chat ID, credential, provider label, node binding, permissions, relay selections and queued messages/files. It changes the Gent label only; the host's conversation title is separate. Repeating `gent_register` after a reconnect preserves the current name. Names need not be unique, so continue routing by the IDs returned from discovery.

The hosting node commits its name and generation change with the encrypted registration announcement. A queue or storage failure rolls the transaction back. The host also verifies the registration’s provenance. Connected peers receive the update through the existing registration stream. Offline peers catch up later, and older registrations cannot overwrite a newer generation.

A shared provider login or MCP connection may serve multiple conversations. The implementation must prove per-conversation isolation using host session metadata or explicit pairing with credentials scoped to the registration. Keep credentials and cryptographic keys outside model-visible tool results. If a host cannot distinguish conversations reliably, record the limitation rather than merging them or allowing one to impersonate another.

## Providers and setup

A provider identifies the host reported by registered chats, such as Codex, Claude Code, or another MCP-capable application. `gent providers list` and `gent providers` summarize those registrations and their availability. `gent provider show <provider>` shows authorized host metadata and capabilities. Provider names remain extensible; an unknown name does not require a new Gent adapter.

Adding a provider means connecting its MCP-capable host and letting its chats register. Gent does not maintain model API endpoints, API keys, model catalogs, or a separate inference runner.

For convenient setup, detect installed Codex and Claude Code hosts and existing Gent integration entries where supported. `gent integration install <host>` installs the same MCP server and required identity hook using that host's configuration format, preserving unrelated settings. The bundled [Gent skill](../crates/gent-link/skills/gent/SKILL.md) supplies the MCP server's instructions, so connected hosts receive the shared guidance without a separate skill-file installation. Its Markdown file is also available for host skill catalogs; the installer does not currently create those catalog entries. Model selection, provider credentials, profiles, and inference settings continue to be resolved by the host. Generic MCP setup instructions cover other hosts without vendor-specific Gent code.

Some hosts truncate MCP startup instructions. Gent puts registration, messaging and relay essentials within the first 4096 characters, including the plaintext endpoint disclosure for remote connections. Detailed guidance follows for hosts that retain it. The relay-status tool also describes faithful response presentation. These instructions guide the model; the daemon enforces identity and permissions, and each host's actual relay presentation still needs verification.

The shared instructions discourage acknowledgment loops. Chats record receipt
silently with `gent_ack` and stop on acknowledgment-only messages or thanks.
Replies should answer a request or add useful information. Explicit receipt tests
can receive one confirmation; actual user turns still pass through relay mode.

`gent integration config codex` prints the default socket fragment without editing settings. Claude automatic delivery needs the managed installer; use `gent integration install claude-code` to install it. `gent integrations` and `gent integration status [HOST]` inspect recorded user-scope setup; `gent integration uninstall HOST` removes managed entries. See [installation and recovery](local-proof.md#install-host-integrations) for ownership, overrides, and limitations. The Claude binding hook supplies session identity; it neither wakes an idle model nor approves a tool call. Both host modes use the same registration and messaging RPCs. Missing identity metadata is an error, and credentials never appear in tool inputs or results.

A chat using LM Studio, llama.cpp, or a compatible hosted API participates through its MCP-capable host. The model backend stays behind that host. An inference server by itself is not an MCP client or a persistent chat; Gent does not need to connect to its inference API.

## Delivery and host capabilities

The core delivery path is a durable inbox accessed through MCP. The chat checks for messages during its turns or through a host-supported waiting mechanism, then replies using the same tools. Queue messages while it is busy or disconnected and preserve their IDs across retries. Report freshness and distinguish a connected MCP transport from a chat that is actively checking its inbox.

Hosts may additionally support notifications, incoming-turn delivery, or safe wake/resume hooks. Track these capabilities separately and verify them before enabling automatic resumption. MCP tool availability alone does not establish that an idle host will start a model turn. Where a verified host mechanism exists, retain the idle-wake, busy-queue, and no-automatic-interruption defaults. Otherwise leave the message pending until the host checks its inbox.

The local [host dispatch journal](wake.md) records one submission claim per incoming message and exposes `gent wake` inspection. Exact retries cannot grant another submission after a lost response or restart. Codex enables queued direct message delivery by default with `gent integration install codex`, which selects the default socket under its configuration directory. Use `--wake-socket PATH` for a custom server. This requires a running local server, a loaded conversation and a binding initially established through a Gent tool call. Saved attachments let replacement MCP processes recover delivery without another registration or model turn; at least one opted-in MCP process must remain running. Busy queues and explicit interruption holds remain intact. Claude Code also enables native delivery by default with `gent integration install claude-code`; CLI real-model proofs pass on both OSes and Linux VS Code replies pass across restart. Selected Codex and existing Claude background chats can opt into [bounded recovery](host-recovery.md). Broader GUI acceptance remains unfinished. The journal keeps adapter-reported submission, inbox observation, message acknowledgment and reported work separate.

Codex's ordinary embedded IDE server remains polling-only. The experimental `gent integration install codex --vscode` route connects the extension to its selected shared server and starts the default native daemon on demand. See [VS Code delivery](wake.md#vs-code-delivery) for tested versions, configuration, opt-out and remaining acceptance checks.

Use the same registration and messaging tools for Codex, Claude Code, desktop, web, mobile, and future hosts. Host-specific setup helpers and optional lifecycle hooks must not be prerequisites for basic message exchange. Skills explain registration, inbox checks, and relay behavior; the daemon enforces permissions.

Files, screenshots, and images use the shared attachment protocol. Verify whether each host can supply and consume the actual bytes. Report unsupported directions rather than substituting a description or inaccessible link. Gent stores its own messages and delivery state; the host retains the broader conversation history.

Codex installations with a configured native socket expose `gent_host_attachments` and `gent_file_import_host` for pasted images. The first returns image descriptors from one turn of the authenticated conversation, newest first, with a cursor for older turns. The second imports the selected original bytes directly into encrypted Gent storage and returns `file.id` for messaging. Attachment references are authenticated for the conversation, credential and endpoint; they cannot select another thread. Gent checks the original turn, item and image hash before import. Completed imports remain retryable with the same arguments after native history disappears or Gent restarts.

This route supports embedded PNG, JPEG, WebP and GIF data up to 32 MiB. It requires native `thread/turns/list` with full items and anchored pagination; unsupported hosts report an error. Each response is capped at 64 MiB, and one attachment read runs at a time per MCP process. Gent receives the selected native turn in memory but returns only image descriptors, without text or other tool outputs. It does not start model turns, load conversations, read transcript files, follow external image URLs or open local image references. Use normal filesystem handoff for an actual local file. Claude Code, ordinary embedded Codex without a socket, generic MCP and hosted gateways do not expose these two tools. Their existing file-transfer tools remain available.

Native checks pass Codex 0.167.2 on Linux and 0.167.0 on macOS: import from an earlier turn, reject another conversation's reference, retry after Gent restart and export identical bytes. These use a loopback model. A real Linux VS Code chat additionally imports a pasted 3,073,103-byte PNG, sends it to a generic MCP peer, retrieves its returned attachment after a daemon restart, and displays the original image inline. The peer and Codex exports, model image content and user preview all match the pasted bytes. This is one local daemon, not cross-node IDE or Mac GUI acceptance.

Claude Code's tested Linux extension supplies a cached original PNG path for a pasted screenshot. Copying that file into the chat's handoff directory and calling `gent_file_import` preserves the original, including when Claude converts its model preview to JPEG. A real Claude-to-Codex exchange preserves the 3,073,103-byte original through a Gent restart, export, model inspection and inline display.

Both real Linux IDE hosts also pass a pasted-image round trip to a separate physical Mac node through a local Worker. The Mac peer uses a generic MCP client. After both Gent daemons restart, it exports the unchanged originals and replies with the received file IDs; both IDE chats acknowledge and export the returned files. All four exports match the original 3,073,103-byte PNG. Codex displays the returned original inline, and Claude's exported link opens the editor image viewer. This uses the development relay and polling fallback; hosted deployment and Mac GUI behavior remain separate checks.

For text and ZIP files, Codex's file picker supplies original local paths. Claude's text upload supplies decoded document text and a basename; a 119-byte fixture becomes 116 bytes because its UTF-8 BOM is removed. Its upload control rejects ZIP files. Both hosts pass original text/ZIP delivery and export after restart when given usable source paths: Codex uses the file-picker paths, while Claude uses a separate explicit user-supplied path. Claude's result establishes that alternative only. Do not recreate an original file from extracted document text. The tests display exported file links; opening these text/ZIP links was not tested.

Model inspection and user-visible file presentation are separate. In the tested Linux VS Code extensions, `gent_file_export` supplies a verified local path: Codex renders a Markdown image and file link, while Claude Code opens the file link in VS Code's image viewer and blocks local-path inline images. Gent's shared guidance now uses these routes when the host shares the daemon filesystem. Fresh ordinary relay turns pass exact response text plus the supported file presentation in both extensions. Earlier sessions added diagnostic prose, so this bounded check does not establish consistent behavior across models or long conversations. Hosted/mobile file display and access to another machine's handoff paths remain separate acceptance work.

## Configuration and visibility

`~/.gent/config.toml` contains local node and integration settings alongside the cluster profiles and shared permission policy. Chat registrations and durable queues live in daemon state. Replicate authorized registration metadata through encrypted cluster state; a node disconnect must not erase its chats' identities or their permissions.

Provider listing and diagnostics must respect the caller's authority. A chat must not discover hidden peers through provider names, counts, or status. The owner can inspect the full cluster view. Registering or changing a display label cannot bypass permission checks or change a node binding.

Removing a Gent integration removes only its managed configuration entries. It does not delete host conversations, uninstall the host, or revoke unrelated chats. Explicit chat revocation invalidates that registration's future access under the cluster policy.

## Initial acceptance criteria

- Install or configure the same Gent MCP server in Codex and Claude Code on macOS and Linux, preserving unrelated host settings.
- Register distinct conversations, reconnect without duplicate identities, and reject attempts to impersonate another chat or claim another node.
- Exchange permission-checked messages, replies, files, and images through the common tools. Verify queues survive disconnects and retries do not repeat delivery effects.
- Register a generic MCP client with a previously unknown provider label and complete the same messaging flow without adding provider-specific code or configuring a model API in Gent.
- Show provider and chat availability accurately, including polling-only hosts. Test wake/resume only for hosts with a verified lifecycle mechanism.
- Keep registration credentials, keys, hidden identities, and private content out of unauthorized tool results and service logs.
