# Gent Shell

Open an interactive terminal on an enrolled native Gent machine. The destination
starts its Gent account’s normal login shell in the account home directory. This
gives the caller **full access as that OS user**, including that user’s files.
There is no SSH service, SSH key setup, port forwarding, or login as another user.

Incoming terminal access starts off on every node. Direct transport must be
available on both ends. In Gent Desktop, open **Permissions → Gent Shell** on
the destination. Add individual source machines under **People**, or select all
enrolled nodes. Then run this on the source machine.

```sh
gent shell studio
```

Existing grants, reviewers and notification preferences carry over during
upgrades. Update scripts to use `gent shell` and `gent permission shell`.
If a running chat still lists the old tool, refresh its Gent connector to
pick up `gent_shell`.

Use a node ID if its name is ambiguous. Resize the terminal normally. Type
`exit`, or press Enter followed by `~.` to disconnect. At the start of a line,
`~~` sends one literal tilde. The shell reads its normal interactive login
startup files. Zsh reads `.zshrc`. Bash reads its login profile and reads
`.bashrc` when that profile sources it. Gent doesn't edit any startup files.

An interactive `gent shell` has no idle time limit. You can leave it at a
prompt or watch a running command without sending keystrokes. Both machines
must stay online and able to verify access. During a session Gent retries a
temporary failure of the online access check up to twice within the original
deadline. Local grant checks continue throughout. A refusal ends the session
immediately. Gent never replays terminal input.

A lost connection, daemon restart, revoked grant or the login shell's own
timeout can still end the session. For work that needs to survive a disconnect,
start `tmux` or `screen` on the destination. After reconnecting, use
`tmux attach` or `screen -r` to return to a running session. Chat sessions
opened with the `gent_shell` tool expire after five minutes without a tool
interaction.

## Using your SSH agent in the shell

For both people and native chats, Gent automatically forwards the SSH agent
available to the **source** CLI or MCP connector. Both daemons must support
forwarding. Check the opening banner or the `ssh_agent_forwarded` field in an
MCP open result. A missing or unreachable agent leaves the terminal usable
with forwarding off.

The login shell gets a temporary, user-only `SSH_AUTH_SOCK`. Run `ssh-add -l`
in a trusted terminal on the source to check which identities its agent offers.
Gent never searches for private keys on disk, copies them, or changes SSH
configuration. The source agent retains control of signing and confirmations.
Gent permits identity lookup, OpenSSH session binding and SSH login signing.
It rejects agent management and unrelated signing requests.

**Use only destinations you trust.** While connected, the chat and other
processes running as the destination user can request SSH authentication
with identities in your source agent. Closing or revoking the shell removes
the socket. It cannot undo an authentication that already completed.

- Use `gent shell --no-agent studio` (or `-a`) for a shell without forwarding.
- For a native chat, set `no_agent` to `true` on `action=open`.
- Set `GENT_SHELL_NO_AGENT=1` before launching the source CLI or connector
  to disable forwarding for that process. Restart an existing connector to
  pick up changes to its environment. Existing forwarding opt-outs remain
  in effect after an upgrade. A chat cannot specify an agent path.

## Permissions and revocation

On the destination, `gent permission shell` lists pending requests, grants and
live sessions. The same view in Desktop offers **Disconnect** to end one session,
**Revoke** to remove a grant, and **Disable all and disconnect** to reset access.
The last action also clears requests and authorized reviewers.

```sh
gent permission shell allow human laptop
gent permission shell revoke human laptop
gent permission shell allow chat-node build-host
gent permission shell revoke chat-node build-host
gent permission shell allow chat CHAT_ID
gent permission shell revoke chat CHAT_ID
gent permission shell disconnect SESSION_ID
gent permission shell off
```

Human and chat access are independent. A human grant applies to the source node’s
owner. A chat grant applies to an exact registered chat or all native chats on a
source node. Use the quoted selector `'*'` for all nodes in the human or chat-node
audience. An all-nodes grant includes future enrolled nodes and replaces individual
grants in that audience. Revoking `'*'` clears that audience. Permissions are
additive. Remove broader grants to exclude someone they cover. Revocation ends
active terminals as soon as their last applicable grant disappears. Disconnect
doesn't undo commands or stop work a user deliberately detached.

## Requests from chats

A registered native chat can use `gent_shell` to check its own access or ask
for it. The destination's running Desktop shows a notification. In Permissions,
review the destination, source machine and chat ID before approving. Approval
persists for that chat until revoked. It doesn't open a shell automatically.
Pending requests expire after an hour. Denying one suppresses duplicates until
it expires. Ordinary messaging, wake and dashboard permissions grant no shell access.

For a headless destination, authorize a specific admin machine as a reviewer
**on the destination**. A reviewer can approve real chat requests, revoke exact
chat grants and disconnect sessions. Only the destination can enable broad
access or add reviewers.

```sh
gent permission shell allow reviewer laptop
```

On the reviewer laptop select the destination in **Permissions → Gent Shell**
and enable **Notify here**, or review requests from the terminal.

```sh
gent permission shell --node studio
gent permission shell --node studio approve REQUEST_ID
gent permission shell --node studio deny REQUEST_ID
```

## Private commands from a chat

Ask a trusted chat to “Refresh the sign-in on the build server and send
the link and private entry field to my Gent Desktop.” A native chat with
a Shell grant on that server can run one private command there. The server
only needs its existing Gent daemon. No second chat or proxy is needed.

Check the **Send to** node and executable in Inbox before entering a value.
Only approve a program you trust with the value. Its arguments and behavior
come from the requesting chat. A program can store, log or transmit its input.
Use a dedicated executable that reads stdin. Programs that need a TTY or ask
several questions cannot use this flow.

The chat calls `gent_shell` with a fresh UUIDv7 from `gent_request_ids`.
This example uses a fictional command installed by the server owner.

```json
{
  "action": "secret_send",
  "node": "build-server",
  "request_id": "<fresh UUIDv7>",
  "purpose": "Staging sign-in",
  "command": ["/opt/example/bin/sign-in", "--read-stdin"],
  "message": "Open the sign-in link and enter the code here.",
  "login_host": "accounts.example.org"
}
```

- `secret_send` starts the command and publishes a signed private prompt.
  Use `url` for a public HTTPS link or `login_host` to wait up to 45 seconds
  for a complete public HTTPS URL on its own line on stdout or stderr before
  entry. Only the requested host is accepted. Never use a bearer link.
  Desktop encrypts the value to the destination process's one-use recipient.
  The chat machine forwards ciphertext. The destination writes one printable
  ASCII line up to 32 KiB to stdin and closes it. Set `newline: false` to
  omit the final LF. Gent discards other output. A successful exit doesn't
  confirm acceptance by the service.
- `secret_receive` takes the same node, purpose, request ID and command,
  plus an explicit `destination`. Use a command whose stdout contains only
  the intended value. Gent seals the exact 1–32768 bytes on success, including
  any trailing newline. Stderr is discarded. With `"desktop"`, the command
  waits for the user to choose **Reveal** or **Copy**. Use UTF-8 text without
  NUL for the viewer. With `"chat"`, the originating node receives a persistent
  private file. The chat gets its ID and path. Use this option only if the
  user wants a copy on that machine.

Use an absolute executable path and separate **public** arguments. Gent runs
the command in the destination user's home with a minimal environment, no
login scripts, PTY or SSH agent. Never paste a private value into a terminal,
command argument, URL, purpose, tool call or message.

Keep the connector running. Repeat the identical call for status. A request
lasts five minutes from ID creation. A status check cannot launch another
command or recreate a file. If the connector or connection closes, the command
may already have run. Verify the application's state before authorizing a new
request. An unsupported node, expired request or revoked grant stops the flow.
Gent never switches to ordinary Shell input. Update both nodes and Desktop
and refresh an older connector if the new actions are missing.

## Trust and transport

The destination checks signed membership, current endpoint ownership and local
policy. The source daemon authenticates the owner or chat credential. A source
machine trusted for a chat is trusted to attest its own registrations. OS users
and programs with unrestricted access to the same account can access its files
and owner credentials. Use separate OS accounts or sandboxing for stronger
isolation. Only allow trusted destinations, since terminal output can include
control sequences. Chat tool inputs and outputs can be retained by the AI host.
Use Gent Secrets for private values.

Gent uses a live end-to-end encrypted QUIC connection. It prioritizes direct IP
paths and compares measured latency on eligible configured and cluster helper
paths. A shared helper can carry encrypted traffic between two laptops without
running a shell or receiving terminal plaintext. Both endpoints must be online.
No terminal input is sent during route selection. Gent doesn't put terminal data
in message history or the mailbox, retry keystrokes, or resume a disconnected
terminal. Normal shell history and the destination's own logging still apply.
