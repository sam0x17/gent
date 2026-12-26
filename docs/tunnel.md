# Gent Tunnel

Open an interactive terminal on an enrolled native Gent machine. The destination
starts its Gent account’s normal login shell in the account home directory. This
gives the caller **full access as that OS user**, including that user’s files.
There is no SSH service, SSH key setup, port forwarding, or login as another user.

Incoming terminal access starts off on every node. Direct transport must be
available on both ends. In Gent Desktop, open **Permissions → Gent Tunnel** on
the destination. Add individual source machines under **People**, or select all
enrolled nodes. Then run this on the source machine.

```sh
gent tunnel studio
```

Use a node ID if its name is ambiguous. Resize the terminal normally. Type
`exit`, or press Enter followed by `~.` to disconnect. At the start of a line,
`~~` sends one literal tilde. The shell reads its normal interactive login
startup files. Zsh reads `.zshrc`. Bash reads its login profile and reads
`.bashrc` when that profile sources it. Gent doesn't edit any startup files.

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
with identities in your source agent. Closing or revoking the tunnel removes
the socket. It cannot undo an authentication that already completed.

- Use `gent tunnel --no-agent studio` (or `-a`) for a shell without forwarding.
- For a native chat, set `no_agent` to `true` on `action=open`.
- Set `GENT_TUNNEL_NO_AGENT=1` before launching the source CLI or connector
  to disable forwarding for that process. Restart an existing connector to
  pick up changes to its environment. A chat cannot specify an agent path.

## Permissions and revocation

On the destination, `gent permission tunnel` lists pending requests, grants and
live sessions. The same view in Desktop offers **Disconnect** to end one session,
**Revoke** to remove a grant, and **Disable all and disconnect** to reset access.
The last action also clears requests and authorized reviewers.

```sh
gent permission tunnel allow human laptop
gent permission tunnel revoke human laptop
gent permission tunnel allow chat-node build-host
gent permission tunnel revoke chat-node build-host
gent permission tunnel allow chat CHAT_ID
gent permission tunnel revoke chat CHAT_ID
gent permission tunnel disconnect SESSION_ID
gent permission tunnel off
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

A registered native chat can use `gent_tunnel` to check its own access or ask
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
gent permission tunnel allow reviewer laptop
```

On the reviewer laptop select the destination in **Permissions → Gent Tunnel**
and enable **Notify here**, or review requests from the terminal.

```sh
gent permission tunnel --node studio
gent permission tunnel --node studio approve REQUEST_ID
gent permission tunnel --node studio deny REQUEST_ID
```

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
