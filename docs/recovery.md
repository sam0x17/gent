# Backup and recovery

Gent can create encrypted backups of a stopped node, verify every payload, extract the archive into a guarded offline directory, and export retained Gent history with recovered files. The owner can assign one archived chat's history to a current local chat or prepare a fresh conversation binding with that history. A lost joined node can be replaced through authenticated SSH or a scoped private invitation using a fresh identity and fresh encrypted streams. Migrating old chat identities, peer permissions or pending work, and replacing a lost cluster owner remain unfinished.

For interrupted work on an intact node, the [local work journal](work.md) records a recipient's start and checked outcome. `gent work` lists reports and `gent work reconcile` records an owner-reviewed outcome or permits a subsequent attempt. These records survive message cleanup but are not assigned through historical recovery. They do not establish exactly-once external execution or make an old database safe to resume.

For a lost cluster owner, [signed recovery evidence](owner-recovery.md) compares surviving nodes' accepted configuration checkpoints through `gent recovery challenge`, `witness` and offline `inspect`. Reports identify missing, stale or conflicting observations. They do not authorize owner replacement or activate old state.

## After a Time Machine restore

Gent pauses a restored node's link if a signed receipt is ahead of its local data stream. A restored sender may also have written new packets before reconnecting. If a signed receipt conflicts with an unconfirmed packet after the last verified checkpoint, Gent asks the reader for its current position over an encrypted channel. The sender can still retry the original packets. Gent pauses the link only if a fresh, signed response confirms that the histories disagree.

Once both peers are running a version with link repair, they automatically establish fresh encrypted streams over the cluster relay. Gent retries the repair channel even when the relay is already sending notifications. Each healthy peer verifies the restored position against its own history, then republishes its chat registrations. A later migration repeats this process for the current streams. Existing node IDs and chat bindings carry over. Messages queued after the pause can travel on the new streams. Gent does not automatically resend earlier work with an uncertain outcome. Leave the daemons running and check recovery by sending a fresh message and receiving a reply in the original chat.

Run `gent status` to see how many links are waiting for the relay, contacting peers, rebuilding or checking chat directories. The queue count in the recovery row covers only those peers. The Gent menu shows the same progress in a disabled row. After the first verified directory comparison the row clears, even if normal synchronization continues. Scripts can read `sync.recovery` from `gent --json status`. It is null when no recovery is active.

Run `gent sync` to see which links are waiting for a repair channel, waiting for an authenticated response or rebuilding. `gent nodes` shows the encrypted link as `repairing` until replacement. `gent doctor` reports a warning even if relay contact is healthy. Keep the other peers online. No new invitation is needed.

A backup can omit messages, acknowledgments and work completed after its capture. If `gent_message_status` reports `indeterminate` for an earlier send, check the outcome with the recipient before repeating the request. This procedure applies to a restored machine that still has its enrolled identity and valid cluster access. The commands below cover offline Gent backup archives.

## Two machines with the same node identity

When both copies run an updated Gent and the cluster relay can reach the active copy, Gent asks whether this machine should be the active network node. A stale connection or an old backup alone does not require a choice.

- Type `yes` in full to activate this copy and put the other one in passive mode. If the active connection changed while you were deciding, Gent checks again.
- Type `no` to keep this copy passive, including after a restart. It keeps its enrollment and local data.
- To change your mind, run Gent in a terminal, open Gent Desktop or Settings, or choose **Re-establish this node as primary for [node name]** from the menu. Opening the dashboard panel alone skips the question. A script or MCP client cannot confirm for you.

Detection requires live relay communication and support on both machines. If one copy is offline or runs an older Gent, stop it before using the other. A local-only cluster has no shared relay to detect duplicates.

## Commands

Keep the recovery key outside node state and separately from the archives. Its private file contains one age X25519 secret string, optionally surrounded by whitespace; Gent never prints the secret. Losing it makes these archives unreadable. Anyone holding it can decrypt archives and create authenticated archives with the same key.

```sh
mkdir -m 700 ~/gent-backups
gent backup keygen --output ~/gent-recovery.key
gent daemon stop
gent backup create ~/gent-backups/node.age --identity ~/gent-recovery.key
gent daemon start
gent backup verify ~/gent-backups/node.age --identity ~/gent-recovery.key
gent backup inspect ~/gent-backups/node.age --identity ~/gent-recovery.key --files
gent backup extract ~/gent-backups/node.age --identity ~/gent-recovery.key --output ~/gent-recovered
gent backup history ~/gent-backups/node.age --identity ~/gent-recovery.key --output ~/gent-history
gent backup history ~/gent-backups/node.age --identity ~/gent-recovery.key --list
```

Close MCP connections using bindings inside the selected node directory before creating an archive. Busy locks or database readers make creation fail without publishing an archive. Gent does not stop or restart services itself. `create` honors the selected cluster and `--cluster`; all other backup commands work without initialized node state and reject `--cluster`. All commands support `--json`.

Archive, key and extraction destinations must be new paths with existing parent directories owned by the current user and not world-writable. Group write access to these parent directories is allowed. Creation refuses keys or archives inside the selected node directory. It never overwrites an existing archive or key. Extraction never overwrites an existing path, including an empty directory, and performs no service, provider or enrollment requests.

## Why a database copy cannot resume a node

The live database contains MLS sending state, receive checkpoints, retained retries, pending messages, and signed configuration history. Restoring an older copy can reuse a sending key or generation, forget already accepted traffic, or attempt to replay history that a peer has retired. A second active copy also shares the original node's identity. An owner copy can sign a competing configuration history.

Successful decryption and valid signatures establish the archive's integrity and historical authority. They do not establish that it is the newest copy or that the original node has stopped. GitHub login authenticates an account; it supplies neither missing encryption keys nor authority to replace a cluster owner. Ordinary daemon restart uses the current committed state and remains supported.

## Implemented offline boundary

The reserved `recovery-required.json` entry marks a directory as offline recovery material. Its contents are informational. Any entry at that path, including an empty file, malformed JSON, directory or dangling symlink, blocks operational access. Errors checking the marker also block access.

Checks cover the supplied path and its resolved ancestors, including nested cluster profiles, missing child directories and filesystem aliases. The CLI checks the original home before reading its profile registry, then checks the selected home. An archived registry therefore cannot redirect a command to an external live node. Configuration reads and mutations, daemon startup, local RPC/file requests, runtime storage, standalone MLS storage and authority replicas check the same boundary. Shell setup, help and completion generation do not use node state.

The guard is an activation check, not a way to stop an already running daemon. Extraction must use a new directory and create the marker before writing any saved state. There is no command to clear the marker or activate that directory. Removing it manually is not a recovery procedure. The trusted OS user can remove markers, copy individual files, or run an older binary that lacks these checks; the guard cannot protect against those actions.

## Archive scope and capture

An archive covers one selected node profile: configuration, signing/RPC keys, databases, local account/gateway records, included conversation bindings, file objects and handoff copies. The manifest lists omitted lock/socket/profile paths and configured external profile, account-store and relay-credential references. External references are not followed. Provider conversation histories and caller-selected external MCP bindings remain outside this scope; Gent cannot inventory all host-owned files. This is not a cluster-wide or provider-chat backup.

Creation holds service, daemon, configuration, invitation and discovered mutation locks. It refuses busy conversation credentials. SQLite recovers hot journals and checkpoints legacy WAL itself, then exclusive transactions and integrity checks protect the database files during capture. Gent never deletes database journals manually or opens the runtime Store to create a backup. Journal recovery can change the source database before capture. Other file contents are not changed; missing persistent lock files may be created.

Sorted inventories record inode, device, size, permissions, ownership and modification/change times. Files are hashed before encryption and checked again during streaming; a final inventory check detects changes and new paths. Symlinks, hard links, special files other than the omitted daemon socket, and state writable by other users are refused. Capturing files concurrently changed by an uncooperative process is unsupported; the trusted OS user can bypass local locks and checks.

Limits are 65,536 inventory entries, 4 GiB per file, 64 GiB of payload, a 16 MiB manifest, 1,024-byte relative paths and 64 path components. Creation also bounds configuration parsing at 16 MiB and held mutation locks at 1,024. These are archive limits, not new live-node storage quotas. Oversized input fails without publishing a partial archive.

## Encryption and format

Archives are standard binary age files encrypted to one X25519 recipient. The implementation uses the age 0.11 line, whose X25519 stream format is unchanged in 0.12; 0.12's additional ML-KEM dependency currently conflicts with the MLS stack's stable KEM API. No external age executable is needed. Creation writes only ciphertext to its temporary archive file and publishes without overwriting. Plaintext payloads use bounded streaming buffers.

The decrypted version-1 container consists of `GENTBK01`, a four-byte big-endian manifest length, canonical JCS JSON, a 32-byte HMAC-SHA256 tag, then each file's raw bytes in manifest order. Directories have no payload. The manifest binds archive/node/cluster IDs, capture time, source path, exclusions, and sorted relative paths with types, lengths and SHA-256 file hashes.

The MAC key is `SHA256("gent-backup-manifest-key-v1\0" || identity)`, where `identity` is the canonical uppercase age secret string without a newline. The MAC covers `"gent-backup-manifest-v1\0" || manifest_bytes`. This authenticates creation by a holder of the private recovery key; public recipient encryption alone would allow forged archives. Manifest authentication precedes parsing and extraction of its paths.

Verification checks the complete authenticated age stream, canonical manifest, every payload hash and exact end of input. It rejects wrong keys, corrupted or truncated data, extra plaintext/ciphertext, duplicate or unsafe paths, unsupported versions and oversized metadata. The unauthenticated age header is capped at 16 KiB. `inspect` performs the same full verification before returning metadata. A successful result proves archive integrity, not current cluster authority or the operational health of an arbitrary saved configuration.

Extraction writes into a new private staging directory with the recovery guard present before the first payload file. After complete verification and file/directory synchronization, an atomic rename publishes it without replacing another path. A filesystem lacking the required no-replace operation causes failure. Directories use mode `0700`; files use `0600`, regardless of original executable or other mode bits. Failed extraction removes only its own staging files. Interrupted processes may leave a guarded staging directory for manual inspection/removal.

The extracted copy retains historical keys and credentials. It must remain offline. Message/file expiry and deletion on live nodes do not remove historical archive copies; archive retention and recovery-key custody remain the user's responsibility.

## Export offline history

`gent backup history ARCHIVE --identity KEY --output NEW_DIRECTORY` creates a private plaintext export of the Gent records retained in that archive. It verifies the complete authenticated archive, including payloads it does not extract. Only `state.sqlite3` is materialized in a guarded temporary directory. The reader opens it with SQLite's read-only, immutable mode, disables SQLite's trusted-schema setting, and performs no runtime initialization, migration, expiry cleanup, network call or queue processing. It removes that temporary database before publishing the export.

The output contains:

- `history.json`: format version, archive/cluster/node IDs, capture time, source database digest, JSONL hashes/counts and file outcomes.
- `agents.jsonl`: historical chat IDs, node IDs, names, providers, activity times and revocation flags. No credentials or credential hashes.
- `messages.jsonl`: original message IDs, participants, exchange/reply/relay references, text, timestamps, inline file contents and attachment descriptors. The saved acknowledgment column supplies the historical acknowledgment flag. Each record also lists recovered file paths and outcomes.
- `files/`: inline files and complete native attachments, named with generated identity-based paths. Original filenames and media types remain in the JSON records. Native files pass chunk authentication and whole-file SHA-256 verification before publication.
- `recovery-required.json`: the offline activation guard. The export is historical data and has no command that activates it as node state.

The export includes expired or revoked historical records still present in the archive. It does not renew their authorization, resubmit messages, issue reply rights, or recreate bindings. A missing native object is marked `missing`; an object saved as unfinished is marked `incomplete`, with no partial plaintext exported. An object marked complete but missing chunks, corrupt ciphertext, mismatched descriptors or wrong message binding makes the entire export fail. The reader does not retrieve absent files from peers or the service. Files that were imported but never attached to a retained message are outside this history export.

Signing keys, local RPC credentials, account/gateway secrets, file decryption grants, MLS state, policy and live queue records are excluded. Provider-owned conversation transcripts remain outside the node archive and this export. Source IDs and hashes establish which authenticated archive the exporter read; the resulting plaintext files are not independently signed and do not prove current cluster authority or independently authenticate each historical sender.

The destination must be new, with the same parent ownership/permission requirements as extraction. Directories use `0700` and files `0600`; publication refuses an existing destination, including races. Limits are 65,536 chats, 65,536 messages, 6 MiB per stored message and 1 GiB of exported JSONL/file content. Known message/file types and table layouts are checked; unsupported schemas or inconsistent records fail without publishing partial output. Interrupted processes may leave guarded temporary directories.

## Assign history to a current chat

Start or enroll a fresh node normally and register its replacement chat through MCP. Use `agents.jsonl` from an offline export to identify the original chat and `gent chats` on the current node to identify the recipient. With the current daemon running, assign the selected history:

```sh
gent history import ~/gent-backups/node.age --identity ~/gent-recovery.key \
  --from-chat OLD_CHAT_UUID --chat CURRENT_CHAT_UUID
gent history imports
gent history status
```

The command authenticates the entire archive and creates a private temporary history export. An owner-authenticated local request pins its manifest digest and selects exactly one archived chat and one current, nonrevoked local chat. The daemon validates JSONL counts and hashes, historical references, selected file lengths and hashes, ownership and private permissions before committing. Failure rolls back records, access and quota together. The temporary export is removed when the command exits normally; a killed process may leave guarded plaintext staging files.

Only messages sent or received by the selected historical chat are assigned, along with their historical participant labels and file outcomes. Other archived conversations remain inaccessible. The recipient reads these records through `gent_history_imports` and `gent_history_messages`; pages contain at most 20 messages and 1 MiB of serialized records. Follow `next_after` while `has_more` is true. `gent_history_file_read` returns ready files in 256 KiB chunks; `gent_history_file_view` returns verified PNG, JPEG, WebP or GIF bytes up to 4 MiB as an MCP image. Missing and incomplete files remain labelled and cannot be read.

The assignment is a separate read grant. It includes retained expired messages and historical labels that the recipient may lack permission to enumerate as live chats. Original message IDs, acknowledgments, timestamps and archive provenance remain attached to the records. They establish historical context only: the old chat, exchange, relay and file IDs confer no live routing or reply rights. Records never enter the current inbox or transport queues. No keys, old credentials, permissions, conversation bindings or pending work are restored. Repeating an old action requires checking current host state; the archive cannot prove that the action never ran.

Imported content stays in separate tables in the current node's private SQLite database. It is plaintext at that trusted endpoint, like current Gent messages, and is not replicated to other nodes or uploaded to the relay. The selected chat can read it through either local MCP or its configured remote gateway; the existing provider/gateway trust boundary applies. Revoking that chat immediately prevents further reads. Another chat needs its own owner-issued import assignment.

### Remove or restore an assignment

`gent history imports` lists current and retired assignments for the owner, including their revisions. An exact repeat of the same archive/source/recipient import is a no-op. To remove revision 1:

```sh
gent history remove IMPORT_UUID --expect-revision 1
```

Removal deletes the imported message/file rows and advances the receipt to revision 2. It stops further reads and frees the content quota; it does not erase copies already read or guarantee forensic removal from storage. A small receipt remains so an old import retry cannot restore access. Explicit restoration uses the same archive/source/recipient and the current retired revision:

```sh
gent history import ~/gent-backups/node.age --identity ~/gent-recovery.key \
  --from-chat OLD_CHAT_UUID --chat CURRENT_CHAT_UUID --restore-revision 2
```

That restoration advances the revision to 3. Exact removal/restoration retries are safe; stale revisions are refused. Recreating an archive produces a different import identity, so overlapping archives can contain the same historical messages. Use source cluster/archive provenance and original message IDs when comparing them.

Each node permits 256 import receipts, including retired ones, 8,192 imported messages, 256 MiB of imported record/file content and 2 MiB of provenance metadata. `gent history status` reports usage. Receipt compaction is not implemented. Ordinary history expiry/cleanup leaves these explicit assignments in place until the owner removes them.

## Recover an import from a later backup

A later full backup contains previously imported messages and their recovered file bytes. List those saved assignments without starting a daemon or creating a live node:

```sh
gent backup history ~/gent-backups/later.age --identity ~/later-recovery.key --list
```

The list reports the archive's live message count and saved import IDs, recipients, revisions, retirement/revocation status, byte counts and provenance. It authenticates the entire archive and reads a guarded temporary database; it does not verify each recovered file's content until that import is selected for export. The default `backup history --output` continues to export only the original live message tables. Choose a saved import explicitly:

```sh
gent backup history ~/gent-backups/later.age --identity ~/later-recovery.key \
  --from-import SAVED_IMPORT_UUID --output ~/gent-recovered-history
```

This produces a version-2 history export with the same JSONL/file layout and an additional `lineage` array. Each entry preserves the preceding archive/cluster/node IDs, capture time, database digest, import ID, source manifest digest, original chat, assigned recipient, recipient revocation flag, import time and access revision. The top-level archive fields identify the newly read backup; the first lineage entry identifies the original source. Up to 64 assignments are retained. Exceeding that limit fails without dropping provenance. Version-1 exports remain supported; older Gent builds reject version 2.

Re-export verifies the selected receipt's identity, message/participant bindings, file descriptors, chunk and whole-file hashes, stored byte counts and supported schema. Inline images retain their original bytes, and missing/incomplete attachments retain their status. It does not export unrelated assignments or combine overlapping histories, even when their original message IDs match. Removed assignments remain receipts and cannot supply content. A saved recipient revocation flag is reported as historical state; an owner may deliberately assign the retained content to a different current chat.

To grant that selected history directly to a current local chat, use the later archive and its key:

```sh
gent history import ~/gent-backups/later.age --identity ~/later-recovery.key \
  --from-import SAVED_IMPORT_UUID --chat CURRENT_CHAT_UUID
```

Choose exactly one of `--from-chat` or `--from-import`. The latter uses the selected import's original chat scope, and does not expand it to other archived conversations. The new assignment gets its own ID and access revision; its provenance includes the earlier assignment. Existing duplicate/removal/restoration rules apply to that new assignment. The old recipient, its credentials and its permissions are never reactivated.

Once captured in a later backup, imported content can be recovered using that backup and its key alone. Earlier archives remain necessary for records or files that were never included in the import. A snapshot taken before removal still contains its earlier history; neither a later removal nor chat revocation can retract old archives. Restoring a raw database as live node state remains unsafe and blocked by the activation guard.

## Recover a conversation binding

Start or enroll the replacement node normally. Close the host's Gent MCP connection before preparing its binding. Choose the historical chat from an offline export, then run one of these commands against the replacement node:

```sh
gent --home ~/.gent-replacement chat recover ~/gent-backups/node.age \
  --identity ~/gent-recovery.key --from-chat OLD_CHAT_UUID \
  --name recovered-chat --binding ~/.gent-replacement/bindings/recovered.key

gent --home ~/.gent-replacement chat recover ~/gent-backups/node.age \
  --identity ~/gent-recovery.key --from-chat OLD_CHAT_UUID \
  --name recovered-codex --host codex --conversation CODEX_THREAD_ID

gent --home ~/.gent-replacement chat recover ~/gent-backups/node.age \
  --identity ~/gent-recovery.key --from-import SAVED_IMPORT_UUID \
  --name recovered-claude --host claude-code --conversation CLAUDE_SESSION_ID
```

Select exactly one of `--from-chat` or `--from-import`. The latter reads an assignment saved in a later backup. Select either an explicit `--binding` path or a supported `--host` with its actual conversation ID. Use the Codex thread ID from that conversation or Claude's session ID, not a chat UUID or display name. For a Claude child, also supply its actual `--subagent CHILD_ID`; Codex children have their own thread IDs. Explicit bindings accept an optional descriptive `--provider`, defaulting to `generic`; host mode supplies its provider label.

The destination must be unused. An ordinary existing binding is never overwritten, even if it has not registered yet. Use `gent history import --chat CURRENT_CHAT_UUID` to add history to an existing chat. The daemon registers a fresh chat and assigns its selected history in one transaction, including registration announcements and quota accounting. Its new identity receives the current cluster's applicable blanket/same-node permissions. Old credentials, explicit peer permissions, reply rights and pending work remain historical state.

Reconnect the conversation with Gent configured to use the replacement node's explicit `--home` or `--cluster`. For an explicit binding, also select the returned binding path. Host mode derives the normal conversation path automatically. Recovery does not edit host settings or move provider transcripts. Close the old connection before changing configuration; for installed entries, use the existing integration uninstall/install workflow to select the replacement home. Check `gent_identity` after reconnecting, then read `gent_history_imports`. Historical messages remain outside the live inbox and must not trigger old actions automatically.

For local bindings, a private `.recovery.json` sidecar records publication. While pending, it holds the newly generated credential and blocks MCP use of that binding. If the daemon is unavailable, a reply is lost or the command is interrupted, rerun the exact same command with the same archive, destination and labels. The retry reuses the credential, chat and assignment. Completion removes the credential from the sidecar; keep the receipt, binding key and `.scope.json` together. Changed arguments, conflicting files, busy bindings or a different node cause refusal. A missing pending key can be recreated from its own record; a missing completed key is never silently regenerated. Removal of the assignment or revocation of the new chat prevents recovery retries from restoring access.

### Recover a gateway conversation

For a remote MCP conversation, create its host namespace on the replacement node through `gent gateway clients add`, with the verified conversation metadata policy and any required OAuth/user/certificate policy. Existing unused conversations in a current namespace also work. Obtain the namespace UUID from `gent gateway clients list`, then prepare the binding before reconnecting the host:

```sh
gent --home ~/.gent-replacement chat recover ~/gent-backups/node.age \
  --identity ~/gent-recovery.key --from-chat OLD_CHAT_UUID \
  --name recovered-remote --gateway-client CLIENT_UUID \
  --conversation HOST_CONVERSATION_ID
```

Use `--subject HOST_USER_ID` exactly when that namespace has a `--subject-key` policy. These values must match the host-owned metadata on its future calls. Prompts, tool arguments, display names and local chat IDs cannot substitute for them. The owner selects the historical read grant; normal host authentication and OAuth user pins still apply on every call. The recovery command neither issues OAuth consent nor pins an unbound grant. A call refused because recovery is pending leaves that grant's user pin unchanged. Raw conversation/user identifiers are hashed before storage; as with ordinary bindings, hashes do not conceal guessable identifiers from someone with registry access.

Select `--gateway-client` instead of `--binding` or `--host`. Both archive selectors remain available, and `--provider` is a descriptive label defaulting to `generic`. Gent refuses an already allocated ordinary gateway binding, even if it has not registered with the daemon. Use `gent history import --chat CURRENT_UUID` for an existing chat. Concurrent host calls and recovery commands share the registry lock: whichever first allocates the binding establishes its destination, and the other operation cannot overwrite it.

Gateway recovery stores a pending/completed record and its credential in private `gateway/state.json`, using registry version 7. Existing ordinary bindings retain their encoding and credentials, and host export formats stay unchanged. Upgrade the gateway executable before recovery; older readers reject version 7. Pending records block tool access and file-download authorization for that binding. The daemon commits fresh registration and history atomically; registry completion is a separate local write. An interrupted or lost reply leaves a reservation for the same credential, so rerunning the exact command finishes publication without another chat. Pending/completed entries count toward existing conversation and registry limits.

Reconnect using the replacement gateway's host credentials or a newly approved OAuth grant. The selected host must actually provide stable conversation metadata; recovery cannot supply missing provider metadata. It does not transfer old access/refresh tokens, host grants, certificates or provider transcripts. A revoked/expired host, removed import or revoked recovered chat prevents retries from restoring access. If host access is permanently revoked after daemon assignment but before publication, the binding stays unusable; the owner can inspect `gent history imports` and remove the assignment or revoke its recipient through the normal CLI. Previously assigned data and network announcements are not rolled back automatically.

## Replace a lost joined node

On the current owner, use `gent nodes` to identify the lost node. From a fresh node directory on the replacement machine:

```sh
gent --home ~/.gent-replacement cluster join CLUSTER_UUID \
  --via user@owner-host --name laptop --replace-node OLD_NODE_UUID
gent --home ~/.gent-replacement daemon install
```

The owner daemon and its configured relay must be available. SSH uses strict host-key verification and the existing owner's local authority. The usual `--remote-gent`, `--remote-home`, and development-only `--relay-endpoint` options apply. Service-backed clusters require login to the same account/service before joining. The active signing owner cannot be replaced by this command. Ordinary invitation files do not authorize replacement; the scoped invitation flow below does.

One signed revision retires the old node ID and signing key and enrolls the fresh identity. A durable removal record commits in the same database transaction and binds the old ID/key to the replacement ID/key. A retry after a lost reply reuses that identity; another fresh directory cannot replace the same retired node. Configuration administration is preserved only if the old node had it. Old node-specific rules, chat IDs, message history, pending sends, reply grants and conversation bindings are not transferred. Existing blanket and same-node rules apply normally to newly registered chats. Configure any new explicit permissions deliberately.

If joining is interrupted, rerun the identical command with the same home, name and `--replace-node` value. Keep the sibling `.joining` directory: it contains the new private identity, trusted old-key pin and retry records. A committed retirement is not rolled back if later stream or service setup fails. Losing the pending identity after that commit needs separate recovery; starting another directory is refused. Completed installations retain `node-replacement.json` and its hash in local TOML; missing or changed records are refused. These files are local recovery evidence, not cluster permission rules.

Signed revocation applies as peers receive current configuration. Offline peers can retain stale authority until synchronization or lease expiry. Service credential removal follows the existing owner maintenance journal and may remain pending during service downtime. On the owner, `gent node removals` reports the old node, replacement identity and cleanup status; service confirmation does not prove that every peer has caught up. The development relay uses a shared credential and has no per-node service revocation.

The new node never opens the archived runtime, resumes an old MLS ratchet or clears the recovery guard. Keep extracted archives offline. Use the separate history assignment or fresh binding recovery above to grant a new chat read access to selected archived exchanges. Pending work and peer permissions still need deliberate migration rules; archived requests must not silently become new sends. Replacing a node cannot remove historical data already held by it or its backups.

## Replace through a private invitation

On the current owner, create an invitation for the exact lost node. Transfer the file privately to the replacement machine, then join from a fresh directory signed into the same account and service:

```sh
# Current owner
gent cluster invite --replace-node OLD_NODE_UUID --out /private/replacement.gent-invite

# Replacement machine, after private transfer and login
gent --home ~/.gent-replacement cluster join \
  --invite-file /private/replacement.gent-invite --name laptop
```

The signed offer pins the old ID and signing key. Claiming it selects one fresh identity; enrollment retires the old member and records the replacement in the same transaction used by SSH. Issuing or claiming the offer alone does not remove the old node. The default preserves the old node's configuration rights; `--no-configure` can restrict the replacement further. Neither a normal invitation nor an altered enrollment request can retire a node. A changed target key, loss of configuration rights needed by the offer, competing replacement or retired replacement identity stops admission.

Interrupted joins reuse the same private file and directory. If the offer expires or is revoked after enrollment committed, the owner issues `gent cluster invite --continue-node NEW_NODE_UUID --out NEW_FILE`, adding `--no-configure` when the enrolled replacement is restricted. This continuation includes the original retirement target from the durable removal record. Transfer it and rerun joining with `--continue`, the same name and the same directory. Before enrollment, a new `--replace-node OLD_NODE_UUID` offer can continue the saved fresh identity instead. The joining journal refuses any offer that drops or changes the original replacement scope.

Gent enrollment uses the invitation's encrypted Noise mailbox; SSH is unnecessary for that path. File transfer still needs an independently trusted private channel. Replacement and continuation offers expire after 15 minutes. Account authentication and service-node credentials remain separate from native replacement authority. Upgrade both endpoints before using replacement invitations; older builds reject the new signed field. Ordinary offers keep their original signed encoding.

## Remaining recovery work

Owner replacement additionally needs current authenticated cluster checkpoints, retirement of the previous writer, and a policy for unavailable or conflicting peers. An old owner's key and backup cannot establish the newest history by themselves. If no trustworthy current authority remains, a new cluster can receive selected archived history through the assignment commands above, without recovering the old cluster's authority. Migration of old chat identities and peer permissions, actual hosted-provider recovery acceptance and pending-work reconciliation remain unfinished. Multi-user recovery authority remains future work.

## Validation

Recovery tests cover marker forms, nested and aliased paths, missing directories, configuration mutation, database entry points, and refusal before local socket access. Archive tests additionally cover encryption and origin authentication, strict parsing, corruption, truncation, unsafe paths, file changes, busy locks/databases, private extraction, exclusions, cleanup and publication races. History-export tests cover expired content, acknowledgment state, omitted secrets, selective extraction, missing/incomplete files, corrupt content and unsupported layouts. The native backup proof captures real MCP text/image/native-file state, exports exact historical PNG/native-file bytes, recovers crash-left WAL and hot journals, checks guarded extraction, and restarts only the original node. Its optional `--peer` mode independently exports the same archive on the peer and compares every output file byte for byte:

```sh
cargo test -p gent-daemon --test recovery
cargo test -p gent-link recovery_guard
cargo test -p gent-link backup::
python3 scripts/prove_recovery_guard.py --gent target/debug/gent
python3 scripts/prove_backup.py --gent target/debug/gent
```

History-assignment tests cover recipient isolation, pagination, exact file bytes, restart persistence, removal/restoration revisions, revocation, transaction rollback, quotas and changed content. Re-export tests cover successive archives, overlapping assignments, provenance, revoked recipients, removed imports, missing/incomplete files, schema changes and corrupt bytes. The native CLI/MCP proof creates an encrypted archive, imports selected history into an independent fresh cluster, reads the original PNG and 2 MiB file, and checks restart, removal/restoration and unchanged live identity/inbox state. It repeats recovery through two later encrypted backups with new keys, deleting the previous archive/key before each recovery, then verifies that a post-removal backup cannot restore the retired import:

```sh
cargo test -p gent-daemon --test recovered
python3 scripts/prove_history_import.py --gent target/debug/gent
```

Its optional `--peer user@peer-host --remote-gent /absolute/path/to/gent` mode also exports both later archives on the peer and compares every resulting file byte for byte. It transfers only disposable proof archives/keys over SSH and removes the peer directory afterward.

Binding recovery tests cover atomic registration/history rollback, pending publication, lost replies, changed or busy destinations, guarded paths and revoked access. The native proof exercises explicit, Codex, Claude and Claude child bindings with synthetic host metadata. The real-host proof resumes the same provider conversation against a fresh node and checks actual tool responses for its new identity, empty live inbox, archived messages and PNG:

```sh
cargo test -p gent-link agent_recovery
python3 scripts/prove_agent_recovery.py --gent target/debug/gent
python3 scripts/prove_host.py --host codex --recover-binding
python3 scripts/prove_host.py --host claude-code --recover-binding
```

The real-host proofs use the installed host's authenticated model access and retain private proof directories and synthetic provider sessions. Add `--use-host-config` for Codex when its configured provider is required; the proof disables unrelated MCP servers and plugins for that run. Neither proof changes saved host configuration.

Gateway recovery adds registry tests for concurrent allocation, pending capacity, strict persistence, OAuth user pins and download authorization. Its native OAuth proof exercises real HTTP and CLI calls, daemon-offline reservation, lost completion, exact archived PNG bytes, refresh, reauthorization, restart and refusal after removal/revocation. Signed-client mode also checks key overlap and retirement. The real HTTP host proof resumes a Codex conversation through a fresh gateway node, while retaining Claude Code's missing-metadata rejection:

```sh
python3 scripts/prove_gateway_oauth.py --gent target/debug/gent --subject-binding --recover-binding
python3 scripts/prove_gateway_oauth.py --gent target/debug/gent --subject-binding --recover-binding --private-key-jwt
python3 scripts/prove_gateway_hosts.py --gent target/debug/gent --recover-binding
```

The last command uses both installed hosts' authenticated model access. It compares actual tool results and image bytes, then removes its private disposable state; provider-managed synthetic conversations remain. These proofs do not establish hosted ChatGPT/Claude or mobile acceptance.

Replacement tests cover lost replies at every pairing step, owner/competing-target refusal, atomic rollback, durable key pins, interrupted publication, schema migration, invitation scope and retries after later revocation. The optional physical-machine proof adds a replacement to the existing SSH workflow:

```sh
python3 scripts/prove_pairing.py --owner user@owner-host \
  --remote-binary /absolute/path/to/gent --relay-token-file /private/relay.key \
  --node-replacement
```

This uses temporary nodes and a local development relay, checks fresh keys/streams and preserved administration limits, exchanges MCP images and a 2 MiB native file after both daemon restarts, and keeps the old archive guarded. It does not prove deployed service cleanup, archive import or owner replacement.

A separate service-backed physical proof passes replacement and scoped continuation in both Linux/Mac directions through local account/relay Workers. It verifies independent transport credentials, automatic old-node service revocation through outages and lost replies, retained privilege limits, PNG delivery, relay turns and exact 2 MiB file bytes across restarts. This uses synthetic GitHub login; it does not establish live consent or deployed service behavior.
