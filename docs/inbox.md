# Gent Inbox

Use **Inbox** in Gent Desktop to review decisions and milestones from your
chats. Open **Inbox settings** and add **General** or another tag to a chat
to enroll it. You can also select **Inbox settings** from that chat's menu
in **Chats**. A new registration starts with no tags.

A question stays under **Needs input** until you answer it or the originating
chat marks it answered or withdraws it. Reading it never answers it. Each
new subject starts a thread. Open any message and choose **Reply** to keep
the conversation going, even after removing the chat's last tag.

## Read and reply in Desktop

Select **Needs input**, **Unread**, a tag channel or an agent. Search matches
message text and sender names within the selected view. **Earlier messages**
loads the next page. A red dot marks an unread message. Selecting a message
in the focused window marks it read. The default reply target alone does
not mark anything read.

Check the sender and quote above the composer before sending. Press **Enter**
to send or **Shift+Enter** for a new line. **+** adds files to an ordinary
reply, even if the chat didn't request a file. To fill a form, use its own
file fields and **Send answers**. Drafts and pending file selections stay
with their target message while switching views in this window. Quitting
Desktop discards unsent drafts.

## Choose what reaches you

Set a prompt on the chat to describe the decisions and milestones you want.
A blank prompt uses the supplied instructions. Chats inherit their assigned
tags and can add tags to a message using the tag descriptions. Desktop channels show the messages carrying that tag. The paired client
and CLI tag filter find whole threads. Editing one message's tags preserves the chat's routing.

**Catch all questions** temporarily includes requests for input from every
chat. It includes open questions Gent already knows about. Chats must
explicitly identify questions using the Inbox tools. Gent never scans chat
history for decisions. Offline hosts learn the setting when they sync.
Switching it off keeps existing threads and restores each chat's normal routing.

By default, questions and direct replies to you alert you. Other updates are
quiet. Set **Notify** or **Quiet** for each category per tag. Any explicit
Notify wins, then Quiet, then the default. A question that also replies to
you uses the question preference. Each device tracks its own alert position.

A focused, visible Inbox client can show **Yes** and **No** on a notification
when the complete sender and question fit. Changing focus, truncation and
multi-field forms require review. OS banners carry only a change hint because
those surfaces cannot reliably confirm unlock and full visibility. Keep the
client running to receive alerts. A suspended browser checks again on resume.

## From a terminal

Use a chat ID from `gent chats` or a unique name. Use `--node` to narrow a
name. Commands that set tags replace the entire selection.

```sh
gent inbox tag Work --description 'Builds and release decisions' --updates quiet
gent inbox tag Urgent --description 'Time-sensitive decisions' --questions notify
gent inbox chat builder --tag Work --tag General --prompt 'Ask before shipping. Report results.'
gent inbox list --pending
gent inbox list --tag Work
gent inbox list --thread "$thread_id"
gent inbox read "$message_id"
gent inbox reply "$message_id" 'Use Friday morning'
gent inbox retag "$message_id" --tag Urgent
gent inbox chat builder --clear
gent inbox catch-all on
gent inbox catch-all off
gent --json inbox settings
```

With no arguments, `gent inbox` lists recent messages. Use `--json` for
structured fields, delivery state and the next `--after` cursor. The ID you
answer identifies the exact message, including a follow-up in an older
thread. For an uncertain result, retry the identical command with the same
global `--request-id` UUIDv7. Use the same files in the same order.

## Answering a form

A standalone Yes/No button sends that word immediately. Within a form,
choose an answer for every field, review the selection and press **Send
answers**. A typed reply remains available independently. Standalone single
choice buttons send the displayed text. Dates include a time zone.

For example, a chat can call `gent_user_post` with a fresh `request_id`,
`question: true`, a short `text` question and the following `fields`.

```json
[
  {"id":"rerun","label":"Rerun failures?","kind":"yes_no"},
  {"id":"target","label":"Target","kind":"single","options":["Test","Preview"]},
  {"id":"platform","label":"Platforms","kind":"multiple","options":["Linux","Mac"]},
  {"id":"jobs","label":"Concurrency","kind":"number","min":1,"max":8,"unit":"workers"},
  {"id":"when","label":"Start","kind":"date_time"},
  {"id":"screens","label":"Screenshots","kind":"file","multiple":true,"accept":["image/png"]},
  {"id":"notes","label":"Additional checks","kind":"text"}
]
```

The same submission from a terminal uses field IDs.

```sh
gent inbox reply "$message_id" \
  --answers '{"rerun":false,"target":"Preview","platform":["Linux","Mac"],"jobs":3,"when":"2027-02-02T10:00 America/New_York","notes":"Verify resume"}' \
  --file screens=first.png --file screens=second.png
```

Each message allows up to four selected files and 32 MiB per file.
The app checks type and size and submits one reply after every import
succeeds. File numbers in the reply refer to the attachment IDs in message
order. Paths stay on the selecting device. **Delivered** confirms receipt of
the message. File downloads have their own verification through
`gent_file_status`. Pending, refused and expired replies stay in the thread.

## Agent behavior

- Check `gent_user_context` for the current prompt, tag descriptions,
  catch-all setting and outstanding question IDs. Continue independent work
  after posting. Only request human input when it changes a decision.
- Use `gent_user_post` for new topics. Obtain a new ID from `gent_request_ids`
  and reuse it for an identical retry. Use `reply_to` for a follow-up.
  An unenrolled chat's questions remain held locally until catch-all applies.
- Call `gent_user_resolve` with the exact `message_id` when answered in the
  original chat. Specify `withdraw: true` to withdraw an obsolete question.
  Leave anything ambiguous open. No response text is copied.
- The ordinary `gent_inbox` tool remains the chat's own mailbox. Replies from
  the human arrive there via normal Gent delivery under the existing
  permissions. Ordinary `gent_reply` on such a message returns to its thread.

Managed Codex and Claude Code integrations install UserPromptSubmit and
PostToolUse callbacks. They read the existing session binding and never
launch a turn. Review the commands in the host's hook settings and approve
them if prompted. Hosts control trust, reloads and retention of tool results.
Gent also includes current outstanding questions on Gent tool results.
Quip and remote clients without these callbacks rely on tool calls and the
agent checking `gent_user_context` each step. No callback can refresh a step
a host never exposes.

## Pair a phone or another browser

On a trusted, always-connected enrolled administrator machine, run

```sh
gent inbox serve --token-file "$HOME/.gent-inbox-device"
```

The server listens on `127.0.0.1:8267` while the command runs. Open
`http://127.0.0.1:8267` locally or through a private loopback tunnel with
the same port. For a phone, a trusted HTTPS reverse proxy on this host can
forward a dedicated private origin to that socket. Preserve the original
Host header, disable request logging and caching of sensitive data, and pass
that exact origin, for example `--origin https://inbox.example.org`. Keep the
proxy private. Only the configured origin is accepted.

Transfer the generated key privately to the device and paste it into
**Pair this device**. The device key grants full Inbox access, including
replies and settings. Anyone controlling the proxy or the client can read
that data. Never put the key in a URL. The browser retains it for the tab
session. **Disconnect** forgets it in that tab. To revoke a key, stop the
server and use a fresh key file when restarting. You can add the web client
to your home screen. Closed apps do not receive push notifications.

## Storage and availability

The account uses native replicas on active administrator nodes in the same
signed cluster. Local-only clusters use their cluster identity. Each node
prefers always-connected hosts when synchronizing, then neutral hosts, then
occasional hosts. Use `gent node availability` to inspect that preference.
An enrolled administrator can manage the replicated inbox without waiting
for an exclusive host lease. Nodes need a current encrypted link and Inbox
capability 17 to exchange changes. Gent's hosted web checkpoints do not
contain the native Inbox database. Ordinary messages to a web chat still
follow that connector's disclosure.

Each device stores its last synchronized view. If two devices are partitioned,
they can independently accept different replies before learning of the other.
Retry on the device that accepted the original submission. That node owns
its ordinary outbound delivery queue, including pending attachments. Its
queued sends resume when it reconnects. You can continue working with a
different replica. A new reply checks the original chat ID and permissions
and starts a fresh Gent exchange, even after ordinary message cleanup.

Inbox records are retained separately from ordinary message history. Each
replica has a 256 MiB record budget, with space reserved for receipts and
answers. If the budget is exhausted, check another host before assuming
the local view is complete. Inbox metadata and message content are private
to the same administrators trusted to manage the cluster.
