# Gent CLI design

The Cargo package is `gent-link`; it installs the `gent` binary. This document describes the planned interface. A subset is implemented for local development; see the [local proof guide](local-proof.md) for the supported commands and current limits. There is no crates.io release yet.

## Command conventions

Use nouns to identify resources and verbs to change them. Bare status commands such as `gent`, `gent node`, `gent cluster`, `gent daemon`, `gent hooks`, and `gent auth` show the current state without modifying it. Plurals such as `gent nodes`, `gent clusters`, `gent chats`, and `gent providers` list the corresponding resources. `gent providers list` is an explicit listing form. Explicit `status` subcommands are also available where they improve discoverability.

The current `gent`, `gent cluster [status]`, `gent node`, `gent nodes`, `gent chats`, `gent chat show ID`, and `gent providers [list]` views use readable text by default. IDs remain complete for copying, timestamps use GMT, and empty inventories explain how registrations appear. `gent node` labels its source as local configuration and works with a stopped daemon; the live cluster and inventory views require the daemon. The cluster summary reports signed configuration and transport readiness. Use `gent auth` or `gent doctor` for account status.

`gent ls` and `gent list` are aliases for `gent chats`. They show the cluster's
known chats grouped by node name, with node connectivity, provider, last activity
and full IDs. Nodes and chats are sorted by name; duplicate names show the most
recent activity first and retain separate IDs. Empty nodes are included, and
offline nodes retain their known registrations. Retired registrations are
collapsed into a count. `--verbose` or `--json` shows the full flat directory,
including retired entries, their last known `node_name` and `node_id`.

Chat lists omit internal senders such as Gent Scheduler and Gent Desktop.
Use `gent chats --include-services` to find their IDs for permission rules.
The owner's JSON view includes `gent_volume` when available, with the latest
Gent message time and sent plus received counts for 24 hours, 7 days,
30 days and all time. See [Gent-active chats](desktop.md) for coverage.

`chat` and `chats` are the canonical command names. The older `agent` and
`agents` spellings remain accepted aliases, including their subcommands.
History selection uses `--from-chat` and `--chat`; the previous flags still work.
JSON directory entries expose `chat_id`, with `id` retained for existing callers.
MCP uses `gent_chats`; `gent_agents` remains a compatibility alias. Identity
responses expose `chat`, retaining `agent` for existing integrations. Names,
credentials and registration IDs are preserved through this terminology change.
See [protocol versions](security.md#protocol-versions) for node wire evolution.

`gent chats clear --dry-run` previews retired registrations eligible for removal
from this node's directory. `gent chats clear` clears those entries and their
summary count. It is retryable and preserves native conversations, retained
messages and revocation records. Other nodes keep their own directory views.
The `ls` and `list` aliases accept the same subcommands.

`gent resolve rtao` looks up an exact name among active conversations.
Use `--node NAME_OR_ID` to choose between a native node and a web connector
with the same chat name. They have separate inboxes. You can also supply a
full chat ID or use `--provider HOST` to narrow the match. Within one node kind,
the newest `last_activity_at` wins when all candidates have known activity and
the newest is unique. Resolving never sends a message or starts a
model. The CLI uses local owner access; MCP `gent_resolve` first filters by the
calling chat's enumeration permissions. See [activity metadata](discovery.md#conversation-activity).

`gent chat show ID` also reports the registration generation. Use `gent chat rename ID NAME --expect-generation N` to change the label you inspected. Omitting the flag makes the CLI read the generation before submitting. On Pro, a cluster owner or delegated administrator can submit a rename from another enrolled machine. A remote request returns its ID and state. Check `gent --json chats` on the requesting machine for the latest `rename_request`, or refresh Chats in Desktop. [Chat renaming and retries](providers.md#rename-a-chat)

Use `--json` for scripts and structured output. It preserves the existing response fields and values, including original labels. Human output escapes terminal controls, line separators and bidirectional formatting characters in labels. A paired link or an active registration does not prove that a remote daemon or host is currently running; the readable views keep those limits visible. Selecting `--home` or `--cluster` applies equally to human and JSON output.

Every command has `--help`, examples, and errors that name the next useful command. Human output should be readable in a terminal. Support `--json` for structured output and stable exit codes for scripts. A scalar getter such as `gent node name` prints only its value and a newline. Put diagnostics on stderr, keep secrets out of output, and avoid prompts when stdin is not a terminal. Commands with missing required inputs should explain what is needed and exit rather than hang.

Interactive commands can guide missing setup steps. For automation, support explicit arguments and `--no-input`. Suggest close command matches without executing a guessed command. Destructive operations identify their target and require an explicit confirmation or documented noninteractive confirmation flag. Status, listing, and idempotent setup do not need repeated confirmations.

## Stats

Run `gent stats` to refresh activity across the cluster. In Desktop, **Stats** opens with the locally cached figures. Click **Refresh** to request current figures from peers. Gent waits up to eight seconds for peers and includes the last complete report from any node that did not respond. A node that has never reported has no figures to contribute.

The **Refresh** line shows how many nodes confirmed their counters for this request, including the local node. **Cluster coverage** also counts previously received reports. Use `gent stats --json` for both counts, per-node observation times and chat IDs. An older daemon that supports only cached Stats omits the JSON `refresh` field.

**Messages sent** counts messages accepted through Gent, including replies. Retrying the same request, delivering a message to its recipient and acknowledging it all preserve the original count. **Bytes sent** adds the UTF-8 size of message text and the original bytes of the attachments sent with it. Transport headers, encryption overhead and retransmissions belong to transport diagnostics. The top ten chats are ranked by messages sent. Chats that share a display name keep separate IDs.

**Babysitter** counts host-confirmed chat continuations and goal resumes separately. A recovery check, a reserved attempt or a manual `carry on` adds nothing. Each native node reports work it accepted locally, including messages sent by web chats it hosted. A chat that changes hosts keeps one entry in the cluster ranking. For portable web chats, the original host records the send when it confirms the saved checkpoint. Losing that host before it records confirmation can leave the send out of Stats.

Each node shows when tracking began. On upgrade, Gent can include native sends and confirmed ordinary chat continuations that still have local records. Earlier goal resumes and earlier hosted sends have incomplete records and are excluded. Activity on an older daemon during a subsequent downgrade can also be missing.

Each node counts accepted sends locally. Once peers have synced, new sends wait for the next hourly check-in or explicit refresh. Peers with matching counters can confirm them without resending the chat list. Changed totals travel over Gent's encrypted relay WebSocket connection, with up to 256 chat IDs per page. Concurrent refreshes share the same requests. Chat names, message text and filenames stay out of these reports.

Idle peers check in hourly. Reports older than two hours are stale. Gent keeps the last complete figures when a peer goes offline or uses only the durable mailbox.

## Setup

With Rust and Cargo installed, the shortest intended setup is:

```sh
cargo install gent-link && gent setup
```

`gent setup` (also `gent daemon install`) guides GitHub login and cluster enrollment, then saves your [node availability](service-setup.md#node-availability) choice before starting the service. Use `--availability always`, `--availability occasional` or `--availability auto` to skip that question. The same flag works with `gent cluster join`. Unattended setup preserves the current setting if you omit the flag.

Setup uses macOS launchd or Linux systemd user services and reports any login or startup requirements. After startup it offers host integrations, shell completions and chat discovery. Each step is also available independently.

```sh
gent auth login
gent cluster join my-cluster-id
gent node name set my-node
gent daemon install
gent daemon install --linger # Linux: start at boot and remain after logout
gent hooks install
gent cluster
```

Use `gent cluster new` to create a cluster instead of joining one. Creation can prompt for a name. Joining requires an invitation or existing membership and cryptographic enrollment approval; knowing a cluster ID does not grant access.

The development build implements `gent cluster join CLUSTER_UUID --via user@owner-host --name laptop` using an already trusted SSH owner account and a configured development relay. Optional `--remote-gent`, `--remote-home`, and `--relay-endpoint` arguments select nondefault paths or a tunneled relay. It preserves node identity on interrupted retries and imports only the development transport credential, never the owner's signing key. Service-backed SSH joins now preserve prior login state and issue a separate node credential; sign into the same account and service first. They use the pinned relay origin and reject `--relay-endpoint` overrides. Private-file enrollment now supports `gent cluster invite --out FILE` and `gent cluster join --invite-file FILE --name NODE`, with list/revoke commands under `gent cluster invitations`. See [invitation enrollment](invitation-enrollment.md) for private transfer, retries, and explicit continuation. See [the tested SSH workflow](local-proof.md#join-another-machine-through-ssh).

To replace a lost joined node, run the SSH join from a fresh directory with `--replace-node OLD_NODE_UUID`, or have the owner issue `gent cluster invite --replace-node OLD_NODE_UUID --out FILE` and join using that private file. The owner retires the old identity and enrolls the new one in one signed revision. Retry using the same directory and options. Selected archived history and fresh conversation bindings can be recovered separately; activation of old encryption state and owner replacement remain unavailable. See [recovery](recovery.md#replace-a-lost-joined-node).

Setup must recover from an interrupted step and be safe to rerun. Preserve device identity, existing settings, and unrelated shell configuration. End with a concise status report and the next action, if any.

The current build guides missing login and cluster enrollment through `gent daemon install`. Use `--new NAME` or `--invite-file FILE --name NODE` for explicit choices, `--headless` for device login, and `--no-input` with an existing login for scripts. `--hooks --shell zsh` (also Bash/Fish) adds shell setup. Completed installs preserve identity and the running daemon; interrupted setup reuses the existing enrollment journals. See [service setup](service-setup.md) for retry behavior. `gent daemon install --local [NAME]` initializes a development cluster. `gent cluster connect` resumes setup or replaces a revoked/expired credential while the daemon is stopped; the daemon automatically renews active account sessions before expiry. See [daemon services](local-proof.md#daemon-services) for the tested systemd/launchd commands, startup context, and state preservation. `gent daemon status` exits 3 when stopped or unavailable while still returning structured status; lifecycle failures exit 1, and successful mutations exit 0.

`gent integration config codex` and `gent integration config claude-code` currently print MCP configuration fragments. The latter includes a required per-call host binding hook. `gent mcp serve --host HOST` selects persistent conversation credentials from host metadata; generic clients can still use explicit `--binding` files. See [host conversation bindings](local-proof.md#host-conversation-bindings) for setup and limitations. `gent integration install`, `status`, and `uninstall` now manage user-scope entries for both CLI hosts; `gent integrations` lists them. See [installation and recovery](local-proof.md#install-host-integrations) for paths, `--config-dir`, ownership, and status semantics. Zsh, Bash, and Fish shell setup is available through `gent hooks install`.

## Nodes and clusters

| Command | Behavior |
| --- | --- |
| `gent` | Show the current node, active cluster, authentication, and daemon status. |
| `gent node` | Show details for the current node. |
| `gent node availability [auto\|always\|occasional]` | Show or set this machine’s preference for future web connector placement. Active connectors stay on their current hosts. |
| `gent node reset` | Archive local node state for fresh enrollment, keeping the GitHub login. |
| `gent node name` | Print the current node's name. |
| `gent node name set my-node` | Rename the current node through signed cluster configuration. |
| `gent node rename NODE_NAME_OR_ID NEW_NAME` | Rename an enrolled native or hosted node from any node with configuration authority. Use an exact ID or a unique, case-sensitive name from `gent nodes`. |
| `gent node web move CONNECTOR [--to NODE]` | Show the web connector’s current host, registered chats and eligible destinations. Supply `--to` with a node name or ID to move the whole connector there. |
| `gent node suspend NODE_NAME_OR_ID` | From an active administrator, suspend another enrolled native or hosted node. Use its exact ID or unique, case-sensitive name. |
| `gent node unsuspend NODE_NAME_OR_ID` (also `gent node resume`) | Restore another suspended node by exact ID or unique, case-sensitive name. Any active member can run this command, including a messaging-only member. |
| `gent node admin grant NODE_UUID` | On the active owner, authorize an enrolled node to submit configuration edits. |
| `gent node admin revoke NODE_UUID` | On the active owner, revoke that delegated capability; pending edits are checked at acceptance. |
| `gent nodes` | List all visible nodes in the active cluster with status and last-seen information. |
| `gent node show <node>` | Inspect a node by stable ID or unambiguous name. |
| `gent node revoke <node>` | Revoke a node's cluster membership through authorized enrollment and key-rotation procedures. |
| `gent cluster` | Show overall status for the active cluster, including node availability and configuration synchronization. |
| `gent cluster status` | Show cluster status and check this node’s current messaging status at the service relay. |
| `gent cluster connect` | Resume service setup or replace an invalid relay credential on an owner or joined node, preserving local identity. Stop the daemon first. |
| `gent cluster renew` | Renew the signed configuration lease locally on the owner, or request renewal from an authorized joined node. |
| `gent cluster new [name]` | Create and select a cluster, establishing its initial owner keys and policy locally. |
| `gent node add NAME` | Issue a code labeled with the cluster and node names, granting admin rights by default, or continue that exact enrolled node. Add `--no-configure` for messaging-only membership. |
| `gent cluster join [CODE]` | Join as the assigned node and start the daemon. With no code, resume a saved join or prompt for a code. |
| `gent cluster invite --out FILE` | Create a private, single-node invitation; expires after 15 minutes. |
| `gent cluster invitations` | List this owner's invitation status without secrets. |
| `gent cluster invitations revoke ID` | Close local admission, then revoke service routing; retry if offline. |
| `gent cluster leave` | Leave the active cluster after showing the consequences for local access and pending work. |

`gent --json node availability` reports the configured `availability` and the `effective` value. The default, `auto`, resolves to `occasional` on a detected laptop and stays neutral (`auto`) otherwise. The top-level `availability` string in `~/.gent/config.toml` is local to this node and needs no `gent config apply`.

For future web connector placement, Gent prefers eligible `always` hosts, then neutral or unknown hosts, with `occasional` hosts as a fallback. Standby nodes pick up changes within about three seconds. A manual move with `gent node web move CONNECTOR --to NODE` overrides the preference.

For example, `gent node rename laptop "Travel Laptop"` publishes the new display name. If several nodes share the old name, the error lists their IDs. A hosted connector has its own directory entry. Renaming it preserves its URL, transport host and chats. Other nodes see the new name as signed configuration synchronizes.

For a repeatable scripted rename, use `gent --request-id UUID node rename NODE_ID NEW_NAME`. A queued response includes the ID to inspect with `gent config request UUID`. When a joined node forwards the rename to a legacy signing owner, it retains the request until the two daemons negotiate wire protocol 10. Older nodes can still receive the resulting signed membership update.

Renaming preserves the node’s identity, keys and permissions. Human-readable cluster and node names remain encrypted in routing storage. A hosted bridge can see the labels in its chat’s authorized view.

Each node belongs to one cluster in `~/.gent`, shared by CLI commands and all chats. A second cluster creation or join is refused. `gent node reset` stops managed services, archives old state, removes its managed host entries, and preserves the GitHub session for fresh enrollment. See [re-enrollment](service-setup.md#re-enroll-an-existing-machine).

New nodes are admins by default. The `ADMIN` column in `gent nodes` shows `owner` for the cluster's signing owner, `yes` for other active admins, and `no` for restricted or suspended nodes. In a cluster with a signing owner, admins submit edits to that owner for acceptance. Use `--no-configure` when inviting a restricted node, or `gent node admin revoke NODE_UUID` on the owner to restrict an existing node. Retrying enrollment preserves any explicit restriction. In the JSON response, `admin_granted` records the signed delegation and `can_configure` reports whether it is effective. The signing owner has independent authority. Its row has `is_owner: true`. Gent returns `null` when it cannot identify a signing owner.

Suspension requires peer-ordered configuration and a service that supports suspension. Use `gent cluster upgrade` to migrate a legacy service cluster. Check the `SIGNED MESSAGING` column in `gent nodes` to see a node’s suspension state. `Host suspended` means the connector’s native host is suspended. A hosted admin keeps its grant but cannot configure the cluster while its host is suspended. The JSON fields `suspended` and `messaging_enabled` distinguish the member’s own signed flag from the effect of its carrier. Both commands require a different active member as the caller.

Before suspending a native host, Gent tries to move its web connectors to ready carriers. If every move succeeds, Gent submits the suspension and reports where the connectors moved. If a handoff still needs review, the terminal lists the connector, its current host and the chat IDs registered through it. Suspension blocks Gent messaging through connectors still on the selected host. For a connector already on another host, the review reports whether Gent verified the handoff. Answer `y` or `yes` to proceed. Enter, `n`, or closing input leaves the host active. Completed moves stay in place.

For scripts, use `gent --json --request-id UUID node suspend NODE_ID`. When a decision is needed and input or stderr is redirected, the command returns `state: "confirmation_required"` and exits with status 1. Review the same request in a terminal. A declined prompt returns `cancelled` and exits with status 1. The `web_handoff.moved` and `web_handoff.recovery` lists describe the outcome. For an admitted request, retry the same UUID or use `gent config request UUID` to check whether it is queued or applied.

Web handoff requires a compatible bridge and ordering service. You can suspend a node while it or other members are offline. Returning members catch up with the signed configuration. A client too old to read the suspension record needs an update on that machine.

On a service cluster, run `gent cluster status` to check this machine at the relay. **Signed messaging** comes from the local configuration. **Relay messaging** shows the relay’s decision and sequence, including a suspension the local daemon has yet to receive. The JSON response includes the relay’s `suspended` and `data_allowed` fields under `relay_suspension`, or an error if the check failed.

`gent nodes` lists signed membership and reports `local`, `connected`, `degraded`, `disconnected`, or `unknown`, with the last verified round trip and its age. Remote connectivity requires a matching encrypted probe reply within 30 seconds; successful evidence remains recent for 90 seconds unless a newer probe times out. Its `data_link` field records pairing to the current signing key, independently of connectivity. A disconnected node can still have running local chats. Authorized owner CLI queries can list the cluster's nodes; chat-facing queries retain their enumeration permissions. See [node connectivity](node-presence.md) for status reasons, restart behavior and the requirement to upgrade both nodes from pre-presence builds.

## Daemon and shell hooks

| Command | Behavior |
| --- | --- |
| `gent desktop` | Open the daemon status window and tray. |
| `gent desktop enable` / `gent desktop disable` | Enable or disable graphical login for the companion. |
| `gent daemon` / `gent daemon status` | Show installation, process, service-manager, and relay connection status. |
| `gent daemon install` | Register and start a service for the current user, including supported automatic startup. |
| `gent daemon uninstall` | Stop and remove the service registration, preserving configuration, keys, and stored state. |
| `gent daemon start` | Start the installed service. |
| `gent daemon stop` | Stop the service without uninstalling it. |
| `gent daemon restart` | Restart the service and retain identity and pending work. |
| `gent daemon logs [--lines N]` | Show recent daemon diagnostics from the service journal or private log file. Keep credentials out of diagnostic output. |
| `gent hooks` / `gent hooks status` | Show Gent shell-hook installation and detected shell support. |
| `gent hooks install` | Install PATH and completion setup for Zsh, Bash, or Fish; detect from `SHELL` or accept `--shell`. |
| `gent hooks uninstall` | Remove only the hooks and configuration entries managed by Gent. |
| `gent hooks remove` | Alias for `gent hooks uninstall`. |
| `gent completions <shell>` | Emit completion definitions for `bash`, `zsh`, or `fish`, without requiring configured state. |

Shell hooks must use a clearly marked managed block or dedicated sourced file. Repeated installation updates that block without duplication. Removal preserves unrelated user edits and explains any manual cleanup needed if the managed block has been altered. Shell hooks do not authorize uploading arbitrary command history or establish provider session identity by themselves. Provider-specific chat hooks and MCP registration belong to the integration commands below. The implemented PATH/completion setup supports `--rc-file PATH`, preserves surrounding bytes, and refuses edited blocks. See [shell integration](local-proof.md#shell-integration) for startup files, activation, and tested versions.

## Authentication and integrations

| Command | Behavior |
| --- | --- |
| `gent auth` / `gent auth status` | Show the signed-in account and session state without printing credentials. |
| `gent login` or `gent auth login` | Sign in with GitHub through a browser, or use `--headless` for device authorization. Both commands verify and reuse an active service session. |
| `gent auth billing [--no-browser]` | Open the signed-in account’s billing page. On a headless machine, print a private link that expires in five minutes. |
| `gent auth renew` | Renew a currently active session during its final seven days, preserving credentials and encryption keys. The daemon also checks automatically. |
| `gent auth logout` | Disable and revoke this installation's service session, preserving encryption identity and local data. Retry if server revocation is pending. |
| `gent integrations` | Inspect Codex and Claude Code user-scope entries; effective host configuration is not yet verified. |
| `gent integration status [host]` | Inspect recorded installation, conflicts, or pending recovery without editing files. |
| `gent integration reload-codex THREAD_ID [--config-dir PATH]` | Reload stale Gent tools on the running Codex server and verify the original chat identity on that thread. |
| `gent integration status codex --live` | Probe the installed endpoint and report connectivity and a bounded loaded-thread count without starting a host or model turn. |
| `gent integration status claude-code --live` | Inspect native interactive/background session metadata without starting or resuming a conversation. Supports `--config-dir PATH` and `--host-binary PATH`; see [live status](wake.md#claude-live-status). |
| `gent integration start codex` | Start or reuse Codex's native background daemon for an intact default-socket `--wake` installation. Supports `--config-dir PATH` and `--host-binary PATH`. |
| `gent integration start claude-code SESSION_ID` | Reopen an existing native background session after checking its Gent binding and `--wake` installation. Takes the full native UUID; supports the same path options. See [Claude startup](wake.md#reopen-a-claude-background-chat). |
| `gent integration recovery enable codex THREAD_ID` | Select an existing loaded chat for node-local automatic startup and idle recovery. Supports `--config-dir PATH` and `--host-binary PATH`; see [recovery conditions](host-recovery.md). |
| `gent integration recovery enable claude-code SESSION_ID` | Select a running, registered native background chat for recovery after an idle crash. Requires saved native provider settings and the full session UUID; supports the same path options. |
| `gent integration recovery list` | Inspect selected chats and their persisted recovery budget without contacting a host. |
| `gent integration recovery inspect AGENT_ID` | Check a selection's native readiness without startup; Claude reports why an uncertain history or job needs owner review. |
| `gent integration recovery disable AGENT_ID` | Remove a recovery selection while leaving native hosts and ordinary MCP delivery running. |
| `gent integration install <host>` | Install MCP, identity binding and automatic host delivery by default. Codex VS Code adds `--vscode`; repeated installs retain that route. `--no-vscode` removes only the editor route; incoming messages always queue a turn. See [host setup](wake.md). |
| `gent integration uninstall <host>` | Remove Gent-managed integration entries while preserving unrelated host configuration. |
| `gent integration remove <host>` | Alias for `gent integration uninstall`. |
| `gent mcp serve` | Serve the shared MCP interface over stdio, connecting the host's registered chats to the local daemon. |
| `gent gateway` / `gent gateway status` | Inspect local remote-MCP grants and limits without probing a listener. |
| `gent gateway clients add NAME --conversation-key KEY --out FILE` | Export a private credential for a trusted host's conversation namespace. |
| `gent gateway clients add NAME ... --tls-client-ca FILE --tls-client-name DNS` | Additionally require a certificate chaining to the pinned CA with that exact DNS SAN. Applies to MCP access and OAuth token requests. |
| `gent gateway clients add NAME ... --subject-key KEY` | Require a distinct host-owned user metadata field, pin each OAuth grant to its first reported user, and scope conversations by user. |
| `gent gateway clients add NAME ... --oauth-metadata URL --oauth-resource URL --redirect-uri URL` | Import published signed-client metadata and public keys, retaining only owner-selected callbacks. |
| `gent gateway clients keys show ID` / `keys set ID --jwks FILE --expect-revision N` | Inspect or replace a signed client's keys without changing its grants or chats. |
| `gent gateway clients keys refresh ID --expect-revision N` | Explicitly re-fetch the client's metadata and keys, preserving its callback selection. |
| `gent gateway run ... --client-metadata ID` | Enable CIMD discovery and bounded runtime metadata/key refresh for an existing signed host. Repeat for additional hosts. |
| `gent gateway clients list` / `gent gateway clients revoke ID` | Inspect or revoke remote host grants. |
| `gent gateway run` | Serve Streamable HTTP in the foreground on this node; non-loopback listeners require direct TLS. |
| `gent gateway service [status]` | Inspect listener readiness and its systemd/launchd registration; exits 3 when unavailable. |
| `gent gateway service install` | Validate and save the complete listener options, then start its user service. |
| `gent gateway service start` / `stop` / `restart` | Control the installed listener independently of its daemon. |
| `gent gateway service logs [--lines N]` | Read the listener's journal or private log. |
| `gent gateway service uninstall` / `remove` | Remove the listener service, preserving the daemon, host grants and stored chat state. |
| `gent gateway oauth requests` | Inspect pending OAuth client requests, callback URLs and decisions without displaying codes or tokens. |
| `gent gateway oauth approve ID` / `gent gateway oauth deny ID` | Decide a specific connection request as the local node owner. |

The [user-controlled gateway](gateway.md) uses authenticated host credentials and required per-call conversation metadata. `clients add --oauth-resource URL --redirect-uri URL` configures an [OAuth client](gateway-oauth.md) with PKCE and refresh support. Hosted provider support and native hosted attachment handles remain unverified.

The hosted account service at `https://api.gent.link` accepts GitHub sign-in. `gent auth login --headless` uses GitHub device authorization, and SSH sessions select it automatically. With `--no-browser`, Gent prints the authorization URL and waits for a local loopback callback. Use `--service ORIGIN` to select a different account service. [Account login tests](local-proof.md#account-login)

To keep a staging login alongside your production login, sign in to Cloudflare Access and give the staging account its own Gent home.

```sh
cloudflared access login --quiet https://staging.gent.link
export GENT_STAGING_CF_ACCESS_JWT="$(cloudflared access token --app https://staging.gent.link)"
gent --home "$HOME/.gent-staging" auth login --service https://staging.gent.link
gent --home "$HOME/.gent-staging" auth billing
```

Staging QA can use a service token by setting both `GENT_STAGING_CF_ACCESS_CLIENT_ID` and `GENT_STAGING_CF_ACCESS_CLIENT_SECRET` with the JWT variable unset. The billing link opens the staging account page. The browser uses its own Cloudflare Access session.

Status checks the service without changing local state and never reports an offline cached identity as authenticated. Status exits 3 when signed out or unavailable. Logout disables the local credential before contacting the service; an offline attempt reports `revocation_pending`, exits 3 and can be retried. Interrupted login can also leave revocation pending until its session commits or the candidate's 15-minute creation window closes. Successful mutations exit 0; malformed state and other failures exit 1. `--json` supports these results without exposing credentials.

Service login establishes an account session. Cluster enrollment establishes permission to receive cluster keys and participate as a trusted endpoint. Account login, recovery, or a changed SQL membership record alone cannot grant access to encrypted data. Service sessions initially last 30 days; the daemon renews active sessions near expiry. Logout revokes dependent node credentials in the service-backed relay prototype; the shared-token development relay remains independent. Guided owner/invitation setup, service-backed SSH joining, automatic session renewal and manual reconnection through `gent cluster connect` are implemented. Private-file invitation enrollment passes local Worker proofs in both Linux/Mac directions, including actual-expiry continuation. Those proofs use synthetic login and SSH forwarding for local Workers. GitHub device consent was also verified against the hosted service. Code enrollment and encrypted messages/files pass between physical Linux and Mac endpoints through the deployed services. The live proof reuses one real account session; the local fixture separately checks independent sessions. Hosted chat enrollment remains unfinished.

Codex and Claude Code CLI setup have equal priority on macOS and Linux. Report VS Code, desktop, web, and mobile support separately; detecting a provider CLI does not establish that its GUI integration works. Both mobile providers have equal priority, starting with iOS.

A web bridge must display: "This web connection is not end-to-end encrypted. Gent's hosted bridge and your AI provider can read messages and files shared through it." Record the authenticated user's choice for that connection. Setup and relay attachment must disclose the boundary, and status must retain it. Scripts must supply an explicit choice when required; absence of an interactive terminal cannot imply acceptance. Determine security mode from the verified route, not the application name or screen. A mobile connection must never silently inherit the web exception.

### Refresh tools in a running conversation

A running host may keep an older Gent connector after an update.
Managed Codex and Claude Code settings carry a version derived from the
native tools and instructions. Approved prompt hooks can tell an existing
chat once per version that its last connector may be stale. Older connectors
can also see `connector_update` in native identity, registration, user context
and request ID results. A matching native connector suppresses this notice.

In Codex, use the `codex_wake.thread_id` from this conversation’s
`gent_identity` with `gent integration reload-codex THREAD_ID`. Pick a
safe time between calls. Codex applies changed MCP settings across the
server. Gent checks the managed socket, binding, registration and loaded
thread. It requests at most one reload and skips that step when the tools
are current. In both cases it calls `gent_identity` through Codex and
reports `identity_verified` only for the original chat, thread and current
catalogue.

If Codex keeps the previous connection open, that connector can release
an idle thread once the same Codex server confirms the replacement.
Other threads keep their bindings. An older connector without handoff
support can keep the thread busy until the host closes it. If identity is
unconfirmed, finish any active calls and use the original host’s Gent
reconnect control. Leave the lock files in place.

A standalone terminal or per-window server
may have no matching control socket. Use the original host’s reconnect
control when available. In Claude Code use **/mcp** to reconnect Gent.

Verify the original chat ID, the new `connector_catalogue` and the actual
tool fields before using new options. Keep pending requests and retry only
with their original IDs and arguments. A reload never requires registering
a new chat.

## Providers

Providers are host labels announced by registered chats. Connecting a host to Gent's MCP server allows its chats to register, without configuring inference APIs in Gent. See [MCP hosts and chat registration](providers.md) for identity, delivery, and capability behavior.

| Command | Behavior |
| --- | --- |
| `gent providers` / `gent providers list` | List providers represented by visible chat registrations in the selected cluster, with node locations, availability, and known host capabilities. |
| `gent provider show <provider>` | Show permitted metadata and registered chats for a host label; never imply that the label authenticates a chat. |

Example host setup and inspection:

```sh
gent integration install codex
gent integration install claude-code
gent providers list
gent chats
```

For another MCP-capable host, configure `gent mcp serve` as its stdio server and use the same registration tools. Setup helpers may detect existing Codex and Claude Code integration configuration; model settings and credentials stay with those hosts. Provider listing reads Gent registrations and does not start inference or scan the network.

## Chats and diagnostics

Additional command families should follow the same grammar as their functionality is implemented:

| Command | Behavior |
| --- | --- |
| `gent chats` | List chats the caller may discover in the selected cluster. |
| `gent migrate CHAT SSH_TARGET [NEW_DIRECTORY]` | [Move one native registration](migrate.md) with its project and matching Quip conversations. Alias `gent move`. Use `--dry-run` to check first, `--source-dir PATH` for other hosts and `--resume [TRANSFER_ID]` to finish an interrupted handoff. |
| `gent permission explain ACTOR_UUID PEER_UUID` | Explain current signed policy gates and matching rules under local owner authority. See [permission checks](permissions.md). |
| `gent permission inherit ACTOR PEER --permission enumerate receive send` | Remove overrides for the exact selectors and permissions, restoring the remaining cluster rules. |
| `gent group` / `gent group list` / `gent groups` | List owner-visible groups and members. |
| `gent group new NAME` / `gent group show NAME` / `gent group delete NAME` | Create, inspect, or delete an unreferenced group. |
| `gent group member add GROUP CHAT_UUID...` / `gent group member remove GROUP CHAT_UUID...` | Change up to 32 members while preserving unrelated membership. |
| `gent group admin grant ADMIN_UUID GROUP MEMBER_SELECTOR --action add remove` | Delegate group membership within an explicit member scope. This affects all rules and existing editing scopes using the group. |
| `gent group admin list` / `revoke GRANT_UUID` / `history [--chat UUID] [--before ROW]` | Inspect, revoke, and audit separate membership grants. See [group administration](administration.md#group-membership). |
| `gent permission admin grant ADMIN_UUID ACTOR_SELECTOR PEER_SELECTOR --permission ...` | Delegate expiring exact-pair permission editing within the selected scope; `--selector-rules` also permits persistent selector rules affecting hidden and future matches. See [chat administration](administration.md). |
| `gent permission admin list` / `revoke GRANT_UUID` | Inspect or revoke editing grants; already accepted rules remain in force. |
| `gent permission admin history [--chat UUID] [--before ROW]` | Page through local and received chat-edit audit records under owner authority. |
| `gent chat show <chat>` | Show permitted identity, location, availability, MCP/host capabilities, and connection security mode. |
| `gent files [status]` | Show local encrypted storage usage, tracked handoff copies, cleanup issues, retained record counts, and active direct transfer IDs, directions and byte progress under owner authority. See [direct file transfers between native nodes](direct-file-transfers.md). |
| `gent files clean [--dry-run]` | Reap expired encrypted objects and process one bounded batch of expired handoff copies. Preserve changed, replaced, and untracked files; `--dry-run` previews without deleting. |
| `gent message send <chat> [text] [--file <path>]` | Send text, files, screenshots, or images under the caller's authority; allow repeated `--file` arguments and messages without files. |
| `gent message reply <message-id> [text] [--file <path>]` | Reply within an authorized exchange, with optional files. |
| `gent message status <message-id>` | Show authenticated delivery and response state available to the caller. |
| `gent config` | Show a redacted effective configuration for the current node and selected cluster. |
| `gent config path` | Print `~/.gent/config.toml` as an absolute path. |
| `gent config validate` | Validate local TOML without publishing changes. |
| `gent config edit [--editor COMMAND]` | Open a private draft with `VISUAL`, `EDITOR`, or `vi`; validate and save locally without publishing. Requires an interactive terminal. |
| `gent config apply` | Submit local cluster/node names and policy to the active owner; the newest accepted revision replaces earlier shared settings. |
| `gent config requests` | List the latest 100 configuration requests submitted on this node. |
| `gent config request REQUEST_UUID` | Inspect a request's queued, applied, or rejected status and its revision or rejection reason. |
| `gent doctor [--online]` | Inspect local configuration, auth, daemon, relay observations, hooks and MCP installation without changing state or starting inference. `--online` also checks the saved account session. See [diagnostics](diagnostics.md). |

Messages carry an explicit authenticated user or chat identity. Do not infer sender authority from the shell's active cluster or a chat ID passed as an argument. Relay and permission-management commands must expose their acting identity and target scope when added.

`gent config edit` edits this node’s `~/.gent/config.toml`. `--editor COMMAND` overrides the environment; quote executable paths and arguments containing spaces. Arguments are passed literally without shell expansion. GUI editors need their wait option, for example `gent config edit --editor 'code --wait'`. `--json` and redirected stdin or stdout are refused. See [editing configuration](local-proof.md#edit-local-configuration) for validation, conflicts and retained drafts.

Configuration mutations accept `--request-id UUID` for retrying an identical proposal. A retry returns the original result; reusing the ID with different content fails. The CLI waits about five seconds for acceptance, then reports a durable `queued` request if the owner remains unavailable. Queued edits survive daemon restarts and do not change effective policy before acceptance. Rejected mutations exit nonzero; `gent config request` can inspect their recorded reason. See [configuration administration](local-proof.md#configuration-administration) for grants, retries, and offline behavior.

Queued status includes `payload_retained`, indicating whether this node still has the full input after transport cleanup. New requests retain it until their authenticated result commits. Older missing payloads can be restored by retrying the identical proposal with its original request ID; a summary alone cannot recreate a policy. `gent history` reports the separate pending-payload budget and missing count. Automatic rerouting to a successor is still part of the unfinished owner-activation workflow.

Incoming delivery wakes or resumes idle chats where the host supports it, queues for busy chats, and never interrupts automatically. Expose pending state and the reason when the host requires a future user turn or inbox check. Bound automatic exchanges and report when a limit is reached.

Distinguish a mobile notification from a chat turn or user response. A notification can invite the user to return without starting a turn. Server coordinators use the ordinary wake/queue policy and can continue authorized work while the phone is unavailable.

`~/.gent/config.toml` holds local settings and the node’s sole cluster configuration. Only each cluster's shared policy and authorized metadata are replicated to its members. Keep authentication secrets and private keys in an OS credential store or protected local key store outside TOML.

## Local message history (implemented)

| Command | Behavior |
| --- | --- |
| `gent history` / `gent history status` | Report message and byte limits, [automatic cleanup](local-proof.md#message-history-and-retries), exchanges, retries, relay selections and pending events. |
| `gent history clean --dry-run` | Preview one bounded cleanup batch. |
| `gent history clean` | Retire exchanges seven days after expiry and eligible chat retry records. |

All support `--json`. Cleanup runs automatically at startup and every 15 minutes. These owner commands require no model call. Message limits and the UUIDv7 chat-request contract are documented in [message history and retries](local-proof.md#message-history-and-retries); encrypted transport and provider histories are separate.

## Give this chat an API key

Tell a registered native chat “I have a staging API key for you. Request it through Gent Secrets.” Keep the key out of the conversation.

### Enter through Gent Desktop

Ask the chat to send its private request to your Gent Desktop Inbox. For example, “For this staging refresh, put the instructions and the public review link above the private field in Inbox. Skip the terminal popup.”

Open **Inbox** or the requesting chat’s tag. A verified Gent Secrets message has an inline **Private entry** section. Check the purpose and destination chat and node. Expand the destination to see the requester, IDs and public reference. If there’s a link, verify its domain and review the full address before choosing **Open in browser**. Gent never opens it automatically.

Only continue if you expected the request. Type or paste a single line of printable ASCII up to 32 KiB in **Private value**. Check **Send to** and choose **Send secret**. Pressing Enter does not submit. Esc, **Clear**, switching apps or leaving the Inbox clears unsubmitted input. You can return until the request expires. Never put a secret in an ordinary reply.

The field closes immediately. **Waiting for confirmation** means Gent accepted the encrypted response for delivery. **Received by** means the named node installed the private file. The application still needs to use it. If **Send unconfirmed** appears, choose **Check status**. Gent never resends the value automatically.

For a transfer to another chat, **Awaiting message receipt** means the collector queued the encrypted message. **Message acknowledged** means the destination acknowledged that specific message. Check file installation and application success with the receiving chat separately. **Delivery declined** means the destination refused delivery. **Entry window closed · No receipt confirmed** means the five-minute acceptance window ended without a known acknowledgment. A delayed receipt can still update the card. An older collector may need to update before it can report a receipt. Never resend a code based on this status.

A native chat can request private entry even when it has no Inbox subscription. Gent creates a chat tag if needed and leaves normal update settings alone. The account Inbox keeps the public request and its outcome. A completed message shows **••••••••** regardless of input length. The paired web Inbox shows status only. System notifications use a generic description.

Desktop seals the value on the machine where you enter it. The requester and Desktop must be on updated native nodes with Inbox administration access. If the requesting MCP process disconnects, reconnect it and have the chat repeat the same status call within five minutes. The requester keeps a local one-use identity in a private file for reconnects, removes it on claim or expiry and clears abandoned expired keys on the next local request. A prepared transfer uses the destination’s key throughout. An open terminal prompt ignores further input after a Desktop claim. Press Esc to dismiss it.

### Enter through a terminal

1. In tmux, look for a **Gent Secrets** popup. In GNU Screen on Linux, Gent opens a temporary **Gent Secrets** window and returns to your chat when the helper exits. Run the multiplexer on the same machine as the chat. Verify the purpose, chat, node and public reference. The chat supplies the purpose. If the destination is unexpected, press Esc.
2. If no popup appears, open a separate terminal on the named Gent node. Over SSH this can be a second pane on the same server. Run `gent secret enter`. A single pending request opens immediately. For several requests, check the purpose, chat, host and public reference, type the number and press Enter. Esc leaves the menu without claiming a request. Use `gent secret enter REQUEST_ID` to open a specific request. Use the same Gent home as the requesting chat.
3. Type or paste only in the masked field. Use a single printable ASCII line up to 32 KiB. Press Enter to encrypt and send, Ctrl-U to clear, or Esc or Ctrl-C to cancel. For multiline or binary data, use the file flow below.

Gent creates a **persistent, mode-0600 file** at `secrets/REQUEST_ID` under the node’s Gent home. The chat gets a receipt and the path, so it can pass the file to the intended application. Remove the file when finished. The terminal, clipboard, SSH host, OS user and application must be trusted. Other processes with the same account privileges, including an agent with unrestricted shell access, can read the file. Masking keeps plaintext out of normal chat and MCP traffic.

### Send directly to another chat

Tell the chat you are using “Ask deployment-helper to prepare for a staging API key. Collect it here and send it directly to that chat through Gent Secrets.” Both chats need native Gent, mutual visibility and permission to send messages both ways. They can run on different nodes.

1. The receiving chat checks that its application is ready and calls `gent_secret_prepare` with the collecting chat’s ID, a short public purpose and a new request ID. Gent creates a one-use receiver and sends a signed readiness notice.
2. The collecting chat calls `gent_secret_request` with that same request ID, purpose and the receiving chat ID as `recipient`. Check **Send to**, the destination node and chat ID in the private prompt. Enter seals directly for that destination. The collecting node saves no plaintext copy.
3. On delivery, the destination calls `gent_secret_accept` with the same request ID. Gent verifies both registrations, permissions and the signed transfer before installing the private file. Only the recipient gets a file path. No manual key exchange is necessary.

The five-minute window starts with the preparation ID and includes acceptance. A `sent` receipt confirms submission for delivery. A message acknowledgment confirms receipt. Only `installed` confirms file installation. Check the application separately before reporting success. Never reuse an entry for a different session. The receiving helper keeps its one-use key in a private file until installation or expiry cleanup. If the host exits early, the next prepare or accept clears abandoned expired keys. The installed file persists until removed.

### View a secret privately

Ask the originating native chat to “Show me the staging key privately in
Gent Desktop.” The chat calls `gent_secret_show` with the installed secret's
original request ID as `secret_id`, a public `purpose` and a fresh
`request_id` from `gent_request_ids`. The original registration and
private file must still be present. Peeking leaves the original file and
the transfer receipt intact.

For a key outside Gent's managed files, the chat can use `pipe: true` in
place of `secret_id`. On `awaiting_source`, feed the returned command
**once**, on the chat’s machine, using the user-authorized source. For
example, use one of these with the returned request ID.

```sh
gent secret offer REQUEST_ID --input /path/to/private-file
trusted-producer | gent secret offer REQUEST_ID
```

The first form requires a private regular file owned by the current OS user
with one link. The second requires a pipe. Never paste a value in a terminal
or put it in an argument. Use a trusted producer that emits only the intended
value on successful completion, with no secrets in diagnostics or tracing.
Both forms preserve 1–32768 bytes of UTF-8 text without NUL, including a
final newline. A pipe cannot report the producer's exit status. Use a private
file after checking the producer succeeded if it can emit partial results.

The helper seals the input for the waiting native connector through a local
one-use socket. It accepts no destination or key from the chat. The connector
holds the sealed value and a temporary key in memory. It publishes a masked
Inbox card and re-encrypts for the claiming Desktop. An `accepted` result
means the connector received the envelope. Poll the original tool call for
publication and delivery status. Keep it running until the peek is complete.
The path and producer command stay out of the Inbox. The command itself may
appear in the AI host history, so use public arguments only.

Open the masked card in Inbox on a trusted screen. **Reveal** shows the
value for 15 seconds. **Hide**, closing the viewer or leaving the window
clears the displayed text. The **Copy** icon copies it without revealing it.
Other applications and clipboard history may retain a copy. Gent does not
clear the system clipboard.

Only the first claiming Desktop gets the encrypted reply. Its key stays in
memory until the five-minute request expires or Desktop exits. Inbox history
keeps a fixed mask and status. The chat sees `offered` when the sealed reply
is committed for that Desktop. This does not confirm that you saw or copied
it. As with other Gent Secrets features, trust enrolled administrators, the
local OS user and the application handling the secret.

For a command on a different enrolled machine, use
[private commands over Gent Shell](shell.md#private-commands-from-a-chat).
The chat can send a private prompt straight to the remote command or have
the command return its output to your Desktop. Neither direction needs a
chat registered on the destination.

### How native entry works

Codex needs the final 12 characters of the request ID and the active tool call visible in one foreground window. Gent recognizes the compact call and the expanded layout with the tool on the row immediately below “Calling”. Claude Code needs the foreground parent terminal. Ambiguous, small, unsupported or disconnected clients use manual entry. A shared Codex server can retain another tmux server’s socket. Gent never chooses the most recently used pane as a fallback. Reconnect the native MCP server after an upgrade if the new tool is missing.

On Linux, Screen and tmux open the helper from the running Gent connector. An automatic update can replace the installed binary without breaking later prompts in that session. The helper needs no fixed install directory or shell configuration. Reconnect a connector started before this fix once to pick it up.

For automatic GNU Screen entry, use a singly attached Linux PTY at least 72 columns by 15 rows. Gent checks the foreground process, client and window twice. Screen 4 uses the fixed Screen header of its window process to identify the window. Screen 5 reports the TTY directly. To match the public reference, Gent checks the visible pages of eligible foreground Codex windows in anonymous memory. It never requests scrollback or saves those pages. Claude Code needs no page check. If process metadata is unavailable, use manual entry. In Screen, press Ctrl-A then C for a shell and run `gent secret enter`.

`gent_secret_request` takes a fresh UUIDv7 from `gent_request_ids` and a public `purpose` of 1–48 characters using ASCII letters, digits, spaces and `._/-`. Repeat identical arguments for status. One live request per chat expires five minutes after UUID issuance. Changing the registration, purpose or target invalidates a retry. An interrupted claim can stay in `entering` until expiry. A retry cannot open a second prompt or recreate a deleted file. After explicit submission a disconnect cannot recall the result.

On an updated node, a supervised Gent helper can publish pending plain
v1 requests from an older native connector to Desktop, even when that
connector only mentions the terminal. This requires an active matching
registration and an eligible Inbox. Ordinary messages cannot create a
private field. Check the original request before starting another one.

Set `inbox_only: true` to skip the automatic terminal popup and return immediately. No Codex progress marker is needed in this mode. While pending, `inbox_published` reports whether the local daemon confirmed publication. Remote delivery and user submission can still be pending. Manual terminal entry remains available.

For either mode, optional `message` (plain text, up to 1,024 UTF-8 bytes) and `url` (one public HTTPS address up to 4,096 ASCII bytes) appear above the private field. Keep both public. They are tool arguments and signed request metadata replicated to native administrator nodes. Never include credentials, private links or bearer tokens. Only the native review shows this context. The completed card drops it. Repeat all arguments unchanged for status. Updated nodes support these requests starting at wire version 25.

Version 1 returns `created`, `request_id`, `chat_id`, `registration_generation`, `node_id`, `node_name`, `expires_at` (Unix seconds), `state` and `next_action`. Only `pending` includes the manual command. Only `installed` includes `path` and `message_id`. Stop on `cancelled`, `expired` or `failed`. A receipt records past delivery. It does not check continued file existence or whether a third party accepts the key.

If automatic entry falls back, the first `pending` response includes a `fallback_reason`. It contains only a category. Gent does not store it or repeat the launch on a status check.

| Reason | Meaning |
| --- | --- |
| `active_call_not_visible`, `request_reference_not_visible` | Gent could see only part of the required Codex display. |
| `no_matching_terminal`, `ambiguous_terminal`, `terminal_changed` | Gent could not identify one stable foreground client. |
| `screen_window_unverified`, `screen_page_unavailable` | Gent could not verify the Screen window, single display or visible page. |
| `terminal_too_small` | The prompt needs at least 72 columns and 15 rows. |
| `lookup_timed_out`, `launch_failed`, `prompt_not_claimed` | Discovery timed out, the helper could not launch, or the request remained pending after launch. |

Use the same pending request for manual entry. If the prompt already opened, continue there.

Native hosts such as Quip can offer their own foreground handoff on a fresh `created=true`, `pending` response from their trusted chat-scoped server. Verify the current attachment, local host and `gent_identity` binding. Suspend normal input, then directly launch the configured Gent executable with the following arguments.

```text
--home NODE_HOME secret enter REQUEST_ID --expect-chat CHAT_ID --expect-generation GENERATION --expect-node NODE_ID
```

The helper owns the single-use claim and terminal. Read status again after it exits. A remote client must direct the user to the request node. This interface has no remote submission endpoint and does not import a host’s memory-only secrets.

## Send a credential through a chat

On the destination machine, create a fresh handoff key in a private directory.

```sh
gent --json secret keygen --identity ./handoff.key
```

Send the returned public URL to the sender through Gent. The sender opens the link, uses the issuer’s Copy control, and pastes on the handoff page. The page encrypts the pasted text for that public key in the browser. The sender calls `gent_secret_send` with the recipient chat ID, a fresh request ID, and the entire ASCII-armored ciphertext in `armor`. A sender who already has the secret in a private file can seal it locally.

```sh
gent secret seal --recipient "$recipient" --input ./credential --out ./sealed.age
```

The recipient calls `gent_secret_read` with the message ID, checks the sender, and saves the returned armor as `sealed.age`. The following command decrypts it directly into a new private file.

```sh
gent secret open --identity ./handoff.key --input ./sealed.age --out ./credential
```

The commands handle 1 to 32,768 plaintext bytes. The output file is created with mode 0600 after authentication succeeds. Supply it to the intended application by file path. Existing files are preserved.

The handoff travels in a Gent message with a single inline attachment named `handoff.age` and media type `application/x-gent-age`. Older recipients can save the base64-decoded attachment and use the same open command. The 0.2.21 text-only flow also works by saving the original armored message body directly.

The handoff uses a fresh key separate from Gent’s node and backup keys. Verify who sent the public key. If the chat or connector could substitute a key, compare the full recipient string over a separately trusted channel before pasting. Anyone with the public key can create an envelope, so check the sender and expected purpose before installing it.

The value stays outside both conversations when the source offers a blind Copy action and the recipient uses the file without reading it into chat. The issuer, browser, clipboard, destination OS user and consuming application still have access. A browser tool that captures the issuer’s revealed key can expose it before encryption. On such a host the user can do the copy and paste manually. A chat with unrestricted shell access has the same file permissions as the OS user. Remove the handoff identity once it is no longer needed.

## Encrypted transport storage (implemented)

| Command | Behavior |
| --- | --- |
| `gent transport` / `gent transport status` | Report packet quotas, receiver checkpoints, tombstones, replay evidence, full configuration history, and interrupted joins holding history. |
| `gent transport clean --dry-run` | Verify and preview one bounded compaction batch. |
| `gent transport clean` | Retire confirmed packet bodies, compact redundant copies and eligible full configurations, and discard old replay evidence. |

All support `--json` and use local owner authority. Authenticated receiver checkpoints allow confirmed ciphertext to retire and release packet capacity. Unconfirmed packets remain available for offline peers. See [encrypted transport storage](local-proof.md#encrypted-transport-storage) for limits, migration, and recovery boundaries.

## Backup and recovery

`gent recovery status` reports the selected node's owner epoch, signing stop, local handoff preparation counts and decision-journal storage reservations. It requires local owner RPC access and returns no signing keys or journal contents. Handoff preparation remains a trusted Rust API; CLI activation is unavailable. See [owner succession](owner-succession.md).

`gent recovery challenge --out FILE` pins the selected node's accepted configuration in a private challenge. `gent recovery witness CHALLENGE --out FILE` records its node-signed observation. `gent recovery inspect CHALLENGE [REPORTS...]` compares reports offline, showing missing nodes and differing or conflicting checkpoints without changing authority. Challenge and witness require local owner RPC access; inspection needs no daemon and rejects `--cluster`. Files must be private, outputs must be new, and collection must finish within 15 minutes. See [owner recovery evidence and its limits](owner-recovery.md). Owner replacement remains unfinished.

`gent backup keygen --output KEY` creates a private recovery identity. `gent backup create ARCHIVE --identity KEY` captures a stopped node. `verify` checks the complete archive; `inspect [--files]` verifies before returning its metadata. `gent backup extract ARCHIVE --identity KEY --output DIRECTORY` publishes a verified, guarded offline copy at a new path. Keys, archives and extraction outputs are never overwritten. Only `create` uses cluster selection. See [backup scope, limits and examples](recovery.md).

`gent history import ARCHIVE --identity KEY --from-chat OLD_UUID --chat CURRENT_UUID` assigns retained historical messages/files to an existing local chat. Use `--from-import IMPORT_UUID` instead to select an assignment saved in a later backup. `gent history imports` lists assignments; removal and restoration require their current access revision.

`gent chat recover ARCHIVE --identity KEY --from-chat OLD_UUID --name NAME` prepares a fresh chat and assigns that history. Choose `--binding NEW_PATH`, `--host codex|claude-code --conversation HOST_ID`, or `--gateway-client CLIENT_UUID --conversation HOST_ID`. Claude children also use `--subagent`; gateway hosts with a user policy require `--subject HOST_USER_ID`. The destination must be unused, and `--from-import` works here too. Reconnect the host to the replacement node after recovery. See [conversation recovery](recovery.md#recover-a-conversation-binding) for retry behavior and gateway authentication requirements.

Restored-node activation remains unimplemented. The CLI refuses state marked `recovery-required.json` before contacting a daemon. Archived node state cannot redirect commands to a live directory. Removing the marker does not make old encryption state safe to resume.

## Synchronization progress

`gent sync` (or `gent sync status`) reports this daemon's encrypted transport
progress, queued outgoing records, packet counters and recent contact. `gent ls`
and cluster status include a compact summary. Use `--json` for the full snapshot;
`gent ls --json` retains its existing chat array.

States distinguish startup, peer connection setup, catch-up, retries, expired
cluster authority and idle transport. Counters reset when the daemon starts.
Idle means no known local transport backlog, not a complete cluster directory:
offline nodes and native host discovery may still have additional chats. Removed
nodes do not contribute to the outgoing queue count.
