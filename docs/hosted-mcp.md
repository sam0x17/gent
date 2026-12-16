# Connect a web or mobile chat

On any enrolled native node with configuration authority, run

```sh
gent node add claude-personal --web
```

Gent creates a named web node and displays its private MCP URL. Paste that URL
into your provider's custom connector settings and select **No authentication**.
The URL itself is the credential; no OAuth client ID, secret or approval step is
needed. Keep it out of chat prompts, screenshots and public logs.

Use another name for each provider account, for example `claude-work` or
`chatgpt-personal`. Each web node has its own enrolled identity and conversation
bindings. Its native host provides the current chat directory, message storage
and encrypted links to other machines. A web node does not join the transport
mesh or maintain a separate directory replica. The machine's current cluster
and native node identity stay the same. Web nodes have the usual open default
permissions; use node/chat restrictions when needed. Node restrictions and
same-node rules continue to use the web node's own identity.

Gent starts the gateway on the creating node and saves a portable checkpoint.
After that, any online native node with configuration authority can serve it.
The carrier and eligible standby nodes keep silent connections to the bridge
while the connector is idle. A connector request or a pending native delivery
can trigger a reachability check. If the carrier disconnects or fails that
check, the bridge invites a standby to restore the checkpoint. A request
made during takeover can take longer while the replacement restores the chat.

Run `gent node availability always` on a machine you keep online, or
`gent node availability occasional` on a machine that sleeps or goes offline.
With `auto`, Gent treats a detected laptop as occasional and leaves other
machines neutral. During automatic failover or suspension, Gent tries available
always-connected hosts first, then neutral hosts, then occasional hosts.
Changing this setting leaves the current host in place. To switch immediately,
use `gent node web move NAME --to NODE`.

Older bridges and clients use periodic lease renewal and takeover checks. Updates
restart the gateway and preserve its messages, node identity and chat bindings. Upgrade all
native cluster nodes with `gent update` for hosted-node routing. Existing web
nodes migrate on their hosting machine and keep their connector URLs and chat
IDs; there is no need to reenroll or register the conversation again.

Migration reads a fixed snapshot while holding the child daemon lock. Before
committing the imported application state and migration record in one parent
transaction, it saves the child's required local hosting feature to block an
independent writer, including older binaries. It then activates the signed
hosting relationship. The original child database remains on disk as a
retained snapshot; conversation bindings stay in the child filesystem. The
parent becomes the live store. If the commit fails, the child stays fenced and
a retry imports the unchanged source again. Once the record is committed,
retries use it without importing again. A failed config save rolls back the
parent transaction.

Migration refuses conflicting records or combined storage limits that would
be exceeded. It also refuses unsupported legacy chat bindings, tracked
plaintext file handoffs/exports, and retained child permission or group
administration requests. Those requests retain their original configuration
origin and cannot safely be reassigned. A refusal preserves the source state
and rolls back the import; these cases need explicit migration support.

This route is **not end-to-end encrypted**. The model provider, Gent/Cloudflare's
web endpoint, and your hosting machine can read connector messages and files.
Other node-to-node traffic continues to use Gent's encrypted transport.

## Use the connector

For local work on a desktop, look for the Gent server that offers
`gent_file_paths`. Its `gent_identity` reports `access_route.mode` as
`native_stdio`. If only the app connector appears after `gent setup`, finish
active work, reload the host and resume the original chat. Verify the local
tools in that chat. A successful wake can precede the host loading new tools.

Opening the app connector in a native chat creates a separate Gent identity.
The hosted route reports `hosted_bridge`. Its `node_name` identifies the web
connector and `transport_node_name` identifies the machine carrying it.
Use the original connection and conversation handle for existing replies,
attachment reads and retries. Installing local tools preserves both inboxes.

Set up the connector on the provider's web or desktop interface first. In a new
chat, enable Gent and ask:

> Register this chat with Gent and let me talk to my target chat through you.

`gent_chats` lists permitted chats from the native host's synchronized directory,
with node names and stable IDs. A unique name such as `cit` is enough.
If a native chat and a connector share a name, pass the intended node to
`gent_resolve` or use a full chat ID. Native discovery can also register
supported conversations. An absent name alone does not establish a different
cluster: the host may still be synchronizing, or a restriction may hide it.

The connector opens a conversation handle, attaches to the selected chat,
sends each turn once, and retrieves the reply. The target needs a working
native wake adapter to answer while idle. The intermediary can be any active
chat with the connector. Neither ChatGPT nor Claude hosted MCP starts a new
turn in an idle web/mobile conversation.

After web works, try the same connector on your phone. Availability depends on
your account and the provider's current rollout. Actual Claude and ChatGPT
mobile acceptance is still being verified. Native Gent mobile apps are future
work.

## Manage a web node

Run these commands on any enrolled native node with configuration authority.
Use the connector name or its node ID. Gent finds its current carrier through
the bridge. Displaying or rotating a URL needs an online carrier. Revocation
also works while the carrier is offline.

```sh
gent node web list
gent node web move claude-personal
gent node web move claude-personal --to laptop
gent node web url claude-personal
gent node web rotate claude-personal
gent node web revoke claude-personal
```

`list` shows connectivity without printing credentials. `url` retrieves the
current private URL. `rotate` invalidates the old URL and preserves the node's
existing chats and conversation handles. Update the provider's connector
settings with the replacement URL. URLs expire after one year; rotation
renews that lifetime. `revoke` disables the connector and stops its hosted
runtime while retaining data. Use a new name to create another web node, or
`gent node remove NODE_ID` to remove the revoked node from cluster membership.

For scripted setup, write the URL to a private file:

```sh
gent node add claude-personal --web --code-out ~/.gent/claude-url.txt
gent node web url claude-personal --out ~/.gent/claude-url.txt
```

Repeating `gent node add NAME --web` on another node retrieves the existing
connector and URL. If setup reports the node is saved but offline, keep the
updated daemon running and check `gent node web list`.
An interrupted URL rotation resumes from its private journal. A revoked URL
cannot be reactivated by repeating setup.

To move a connector, run `gent node web move NAME` to see its current host,
registered chat IDs and eligible destinations. Add `--to NODE` to choose the
new host. Its daemon needs a ready standby for this connector. Gent checks
that the destination restored the connector and that signed membership lists it
as the host. The URL and registered chats stay together. If a move times out,
check **Hosted by** in Nodes and use the same request ID to retry within five
minutes of the original request.

Each machine can host up to 16 web nodes. Hosted state lives under `~/.gent/web`;
these are managed runtimes, with no profile selection or separate logins.
Existing OAuth gateway commands remain available for hosts that require OAuth;
see [OAuth setup](gateway-oauth.md).

## Interruptions and files

If the app reports an internal error such as `-32603`, keep the original
handle, request ID and arguments. Check `gent_identity` on the same connection.
Recover pending messages with `gent_inbox` or the answer to a blocking
request with `gent_wait` and the original message ID. A tool can finish
locally before the bridge returns an error.

Gent checks that the encrypted attachment is stored on the relay before
saving a connector checkpoint that references its local chunks. A receiving
carrier verifies the relay's manifest and complete chunk list, including
for files received before an upgrade. A short delay retries only the save.
The background worker can continue after the original call times out.
Carrier diagnostics report the failure stage and status codes without
printing conversation handles, file contents or connector URLs.

An offline gateway returns `503`. Gent does not replay interrupted tool calls.
Retry a send with its original request ID, or inspect its work/turn status;
creating a new request ID can duplicate work. A disconnected waiting call can
be resumed against the same turn ID. Replies remain on the daemon.

`gent_wait` and `gent_relay_turn_status` read the same responses for the
same conversation, turn and cursor. A pending turn with `intake_evidence:
unconfirmed` may already be queued in the native chat. An explicit acknowledgment
sets `request_acknowledged` (also returned as `received`). A visible progress
or final response gives `target_responded`, even if the chat skipped that
acknowledgment. For the person replying, `gent_message_status` stays `queued`
until the recipient acknowledges the response. Wait and status reads preserve
the response in the inbox until acknowledged, and its turn history remains
available afterward until expiry.

Include all ready `file_ids` together when answering a blocking request.
A final answer closes the turn. Send any authorized later file separately
to the original sender's exact chat ID when permissions allow.

Use the received `attachments[].id` for `gent_file_status`. Each send assigns
new IDs. When available, the sender's `gent_message_status` shows the same
IDs with local verification and relay progress. An acknowledgment records
message receipt only. Check `local_verified` on the receiving registration
and verify the downloaded bytes against the descriptor.

`gent_file_read` and `gent_file_view` work through the bridge. Inline raster
images are supported. Hosted bearer download links are not supported yet,
and provider attachment rendering still needs acceptance testing.

Conversation handles separate saved chats within each connector. They do not
authenticate the provider's actual chat ID. Someone with both the connector URL
and a copied handle can access that conversation. Rotation preserves handles;
revocation blocks all further connector requests. Apply mandatory restrictions
to the web node when needed.
