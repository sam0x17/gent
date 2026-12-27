# Move a native chat

In Gent Desktop, open **Chats → All chats**, use **⋯** beside the chat and
choose **Move chat…**. Enter an SSH alias or `user@host` and a new project
directory on that machine. Use **Hide** to keep working in Desktop and
**View progress** in Chats to reopen the move. Keep the app running until
the move finishes.

The CLI accepts a unique chat name or its exact ID from `gent chats`.
`gent move` is an alias for `gent migrate`.

```sh
gent migrate builder sam@studio 'workspace/builder' --dry-run
gent migrate builder sam@studio 'workspace/builder'
```

Omit the destination to enter it at a terminal prompt. Relative destinations
start in the destination user's home. Quote `'~/workspace/builder'` so the
local shell leaves the tilde for the destination. The parent must exist.
Gent stops if the destination exists, even as an empty directory or dangling
symlink, or if the destination has a different active registration with the
same name. A dry run checks the hosts, registration, paths and inventory,
and reports the byte and conversation counts. It reserves no space.

## Before moving

- Update Gent across the cluster. The source and destination need running
  Gent daemons, active native membership in the same cluster and cluster
  administration. Peers need wire capability 28 to follow a moved chat.
  Hosted connectors use `gent node web move`.
- Verify SSH access from the **source** to the **destination** as the user
  running Gent. Gent requires a known host key and noninteractive login.
  Use SSH config aliases for ports and jump hosts. Gent disables SSH agent
  forwarding for the move.
- From a third machine, Gent finds the source through the chat directory
  and connects to its node name over SSH. Override that SSH alias with
  `--source-ssh`. The destination alias must work on the source.
- Pause edits and Quip activity in the project. Finish scheduled launches
  and receive and acknowledge pending Gent messages. Publish any legacy
  file-backed dashboard as portable HTML first.
- Review the directory and choose a trusted host. **Hidden, untracked and
  ignored files are included**, even local configuration and build outputs.
  Use a standalone checkout. Gent rejects linked Git worktrees, sockets,
  devices and FIFOs. Symlinks retain their targets, including absolute paths.

## What moves

Gent preserves the named chat's ID, registration, appearance, activity
counts, dashboard revision and publication, and wake schedules with their
next due times. Chat-ID permissions continue to refer to that ID. Node rules
apply to the new host. Review absolute paths in job prompts after the move.

Gent detects a bound Quip session's working directory. With the Quip
integration enabled, run Quip on both hosts. Gent exports **all non-deleted
conversations in that Quip profile with the same working directory**,
including their branches. It imports them with fresh Quip IDs in the new
directory. Only the selected conversation inherits its Gent registration.
Deleted Quip chats stay archived on the source.

For other hosts, supply the project path on the source or enter it at the
terminal prompt.

```sh
gent migrate reports build-server 'projects/reports' --source-dir /work/reports
```

Codex and Claude Code transcripts stay with their host apps. Reopen the
same native session on the destination to use its new Gent binding. For a
manual MCP binding, use the new binding path in the receipt. Local Gent
message history and work journals remain on the original node.

## Interruption and recovery

Source project files and Quip conversations stay in place. Gent verifies
the copied files and rechecks the source before retiring the old binding
and schedules. If an import stops before handoff, the original registration
remains active. Inspect any copied directory and imported conversations
before retrying. Gent never merges or overwrites them.

If handoff is unconfirmed, use the recovery command from the error on the
**original source** with the same destination and transfer ID.

```sh
gent migrate CHAT_ID SSH_ALIAS --resume TRANSFER_ID
```

If the window closed before you saw the transfer ID, omit the ID after
`--resume`. Gent checks the latest pending handoff for this chat and verifies
that the SSH target is the recorded destination.

This finishes the same handoff without copying the project or importing
conversations again. Check the chat ID and host in `gent chats` before
resuming work. Each chat can move up to 32 times. Let the directory sync
before retiring a former host. A new peer needs the original signers
enrolled to verify a handoff history it hasn't seen before.
