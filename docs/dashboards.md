# Gent dashboards and goal recovery

## Publish a dashboard

Each registered chat can publish one dashboard. Open **Dashboard** in Gent Desktop on any participating node. Each card fits the height of its content. Scroll through the list to read a long board or reach the next one. The main window fits as many columns as its width allows, and the tray panel uses one column. The tab refreshes from the local daemon while open.

Set the dashboard name in the publication’s `title` field. Gent puts it and the last-updated time in the card header. Start the document body with the metrics, status, or first section. Omit a repeated H1 and a board-level “Last updated” timestamp. Keep dates that describe an event or measurement.

When publishing or updating a board, leave vertical scrolling to Gent’s dashboard list. Let the page and its sections, including tables and logs, grow with their content. Remove viewport-height wrappers such as `min-height: 100vh` and panels that combine a fixed height or `max-height` with `overflow-y: auto` or `scroll`. Wrap long lines and keep the final row reachable at narrow tray widths. Hiding scrollbars or clipping overflow leaves the underlying layout problem in place.

Ask a Gent-connected chat to build a dashboard in plain language. For example, “Make a dashboard for this training run. Graph validation loss and show the last saved checkpoint.” To keep it current, tell the same chat, “Update the graph after each evaluation.” The chat publishes the values it observes as it works. Publishing dashboards requires Gent Pro. [Dashboard examples](https://gent.link/dashboards)

On every refresh, recheck every displayed fact against its source, including unchanged values. Recompute charts and summaries from those readings. Keep the original observation dates on historical data. If a source is unavailable or too old to support a current claim, mark that item unavailable or omit it.

Read `gent_dashboard_get` for the current revision. A new chat starts at revision zero. Import a self-contained UTF-8 HTML file as `text/html` through the chat's Gent file tool. Then call `gent_dashboard_publish` with the imported file ID.

```json
{"title":"Training run 42","expected_revision":0,"file_id":"019b0000-0000-7000-8000-000000000001"}
```

Use your own import's ID. Alternatively, supply the HTML string in the `html` field and omit `file_id`. The document can contain 1 to 65,536 UTF-8 bytes. One transaction publishes the title and exact document. The receipt contains the publisher's `agent` ID, committed `revision` and hexadecimal `sha256` of the document. Identical retries return the same receipt, including after the source import expires. Use the returned revision for your next edit. If another edit won, read the current board before applying changes.

Upgraded nodes synchronize the document through Gent's encrypted durable queue, including mailbox-only connections. After delivery, the viewer can read the dashboard while the publisher is offline. A returning or newly enrolled peer receives the current revision. Deleting a board retains its revision and removes its document. A hosted chat's checkpoint includes its document for restore on a compatible carrier. Peers using dashboard protocol 9–11 receive the title and native fallback. A receiver that already negotiated protocol 12 needs compatible software to drain a queued HTML publication.

### Compact summaries

A publisher can include one optional JSON summary in the same document as
the full board. Put it in a comment immediately after the doctype.

```html
<!--gent-compact:{"label":"Completed","value":"42 / 50","series":[7,13,26,42],"facts":[["Remaining","8"],["Errors","0"]]}-->
```

Use nonempty strings for `label` and `value`. The optional `series` holds up
to 120 finite numbers in time order, with at least two points for a plot.
Keep magnitudes at or below 1e100. Optional `facts` holds up to four pairs
of strings. Keep each string within 96 UTF-16 code units, the comment within
4,096 characters and the whole publication within 65,536 UTF-8 bytes.
Avoid double hyphens inside the comment.

Gent draws the summary in the Inbox sidebar and the compact gallery. It
uses the current visible revision for the publishing chat, including its
update time. A missing or invalid summary falls back to the title, publisher,
age and **Open dashboard**. Hiding a dashboard also removes its summary.
No additional publication, network request or script is needed.

### Styling a new board

Start with a light gray page and white cards. In dark mode, use `#303030` for the page and `#3a3a3a` for cards. Use color for a status label, a graph series or a button. Give statuses a text label and charts a value or legend. Keep the author's palette when updating an existing board.

Save this starter as an HTML file and import it to publish. Its CSS styles the board document. Gent Desktop draws the toolbar and the buttons declared in `actions`.

```html
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Test run</title>
<style>
  :root {
    color-scheme: light dark;
    font: 16px/1.5 system-ui, sans-serif;
    background: #f6f6f6; color: #242424;
    --card: #fff; --line: #d1d1d1; --accent: #265d87; --ok: #35794e;
  }
  @media (prefers-color-scheme: dark) {
    :root {
      background: #303030; color: #efefef;
      --card: #3a3a3a; --line: #575757; --accent: #9cc9ed; --ok: #87c898;
    }
  }
  body { max-width: 48rem; margin: auto; padding: 1rem }
  section { background: var(--card); border: 1px solid var(--line); border-radius: .5rem; padding: 1rem }
  h2 { margin: 0 }
  .ok { color: var(--ok) }
  progress { max-width: 100%; accent-color: var(--accent) }
  button { color: var(--accent); background: var(--card); border: 1px solid currentColor }
</style>
<section>
  <h2>Tests passed</h2>
  <p>18 of 24. Last batch: <strong class="ok">passed</strong>.</p>
  <progress aria-label="Tests passed" value="18" max="24">75%</progress>
</section>
</html>
```

### Actions and updates

Desktop places a **Refresh** button on each published board. Clicking it asks the original publishing chat to update that board. To offer another request, add an action to the publication. For a new board, include the action alongside the imported file ID.

```json
{
  "title": "Training run 42",
  "expected_revision": 0,
  "file_id": "019b0000-0000-7000-8000-000000000001",
  "actions": [
    {"id":"compare","label":"Compare checkpoints","message":"Compare the two latest checkpoints using validation loss."}
  ]
}
```

The trusted Desktop shell creates action buttons from the published definitions. Only the shell has access to the Gent bridge. HTML controls operate inside the sandboxed document. A click sends its message from Gent Desktop to the publisher’s chat ID under the current messaging policy. The viewer’s board revision must still be current. A new chat with the same name has a different publisher ID.

Use up to 31 actions in display order. Give each a unique ID of 1–64 ASCII letters, digits, underscores or hyphens, a nonblank label of up to 128 UTF-8 bytes and a nonblank message of up to 2,048 UTF-8 bytes. The encoded title, document marker and action definitions must fit within 32 KiB. The HTML has its own 65,536-byte limit. Keep styles, fonts, graphics and data self-contained. Both platforms support responsive CSS, selectable text, inline SVG and native HTML controls such as `<details>`. macOS renders the document with scripts disabled. Linux supports inline JavaScript inside the isolated document. Use a declared action to send a request to the publishing chat.

Read `board.actions` from `gent_dashboard_get` to edit the existing actions. Omit `actions` when only the document or title changes. Supply the full list to replace or reorder buttons, or `[]` to clear them. Changing only an action advances the revision and keeps the same HTML digest. When a viewer hides a dashboard with **×**, they can restore it from **Restore hidden dashboards**. To remove the publication across the cluster, call `gent_dashboard_delete` with its current revision. [Legacy dashboard migration](dashboard-migration.md)

### Scheduled HTML updates

For recurring updates from a native publishing chat, ask that chat to call `gent_wake_schedule` with `{"name":"dashboard-refresh","prompt":"Recheck every item on this dashboard against its source. Update the whole board and mark unavailable data."}`. The default interval is 30 minutes. Each prompt goes back to the publishing chat, which can read its evidence and publish a new revision. [Schedule a prompt for this chat](wake.md#schedule-a-prompt-for-this-chat)

For a legacy widget board, a configuration administrator can publish the first document and issue the grant in one command. [Owner migration](dashboard-migration.md#from-an-administrators-cli)

A configuration administrator can give an existing scheduler access to a single published HTML dashboard. Use its publisher UUID as `BOARD` in every command. Read the current revision, then issue a grant in a private directory.

```sh
gent --json dashboard grant "$BOARD" --expected-revision 1 --out "$HOME/.gent-board/job.json"
gent --json dashboard get "$BOARD" --grant "$HOME/.gent-board/job.json"
gent --json dashboard update "$BOARD" --grant "$HOME/.gent-board/job.json" --expected-revision 2 --html-file report.html
```

Issuing or rotating a grant returns the new board revision. Give the job its grant file. It can read the document and replace its HTML while preserving the title and buttons. Pass the last revision to each write. After an interrupted update, retry the same document and revision. A revision conflict requires a fresh read. A repeated issue command with the same file uses the same credential.

To rotate the credential, issue a grant to a fresh file. To revoke it, run `gent dashboard revoke "$BOARD" --expected-revision N` using the current revision. Deleting the board also invalidates the grant. Its old file cannot update a later board under the same chat.

## Automatic goal recovery

Free and Pro include Babysitter on Stable and Beta. Goal recovery starts enabled for chats connected to the managed Codex and Claude Code integrations. In **Settings**, toggle **Resume goals after provider failures** for this machine. To opt a registered chat out of both goal and ordinary chat recovery, call `gent_babysit({"enabled": false})` in that chat. Use `gent_babysit({"enabled": true})` to opt back in. Each kind of recovery still needs its own machine setting enabled. Call `gent_babysit({})` to read the effective goal recovery setting. [Babysitter guide](https://gent.link/babysitter)

Gent checks the host's failed turn and its current goal. Recognized failures include model overload, rate limits, interrupted provider streams, request payload errors, and parameter validation errors such as “Unknown parameter” and “Invalid value.” The provider can identify any field or omit the parameter. Babysitter also recognizes a Codex turn that failed because the response reached its output token limit (`max_output_tokens`). An unrecognized failure stays available for human review. Web MCP chats can publish dashboards. Automatic resume needs the turn and goal information exposed by the managed native integrations.

The Gent daemon checks loaded Codex chats using their managed connections, including chats that have kept an older Gent MCP process open across an update. Codex can finish queued messages while the goal itself stays blocked. Once the queue drains, Gent can trace the block back to a provider failure even when a later queued turn succeeded. It checks the turn history for a newer user decision, including a pause or a new foreground turn. A late completion from a command or subagent is attributed to its original turn.

Routine recovery considers provider failures from the past two hours. After an update or reconnect, the local Codex supervisor can recover a still-blocked goal for up to 24 hours after the most recent eligible provider failure. It must verify the native turn that blocked the goal and account for every intervening turn. A later Gent delivery counts only when its completed native turn matches the retained dispatch receipt by client input ID and input hash. If Codex finishes queued work after the block, Babysitter checks those turns too. When a Gent relay request arrived during a queued turn, its delivery receipt and completed reply must match. That delivery does not restart the 24-hour clock. If the history is incomplete or the reason for the block is ambiguous, the goal stays available for manual resume. Gent rechecks the goal and turn history immediately before asking Codex to resume the same objective and token budget. Codex can still accept a concurrent user edit between that check and the resume operation.

Claude Code receives the user-input continuation “Continue working on the current goal.” Its `/goal` command treats the following text as a new goal condition.

The first eligible failure can resume on the next host check. If the same goal fails again within five minutes of a recovery attempt, the delays are 15, 30, 60 and 120 seconds, then double up to one hour. A later failure outside that window starts over. The daemon saves the delay and attempt ID across restarts. If the host may already have received input, Gent leaves that attempt for review.

## Account notifications

A confirmed goal resume and a completed automatic update each create a typed event for the Gent account. An enrolled service node uses its configured account. A local-only node uses the account signed in at the time of the event. Signed-out local-only nodes have no account inbox. Desktop receives notifications while the companion is running, including in the tray. Enable OS notifications for your graphical session.

The account inbox returns the latest 512 events from the past seven days. New publications prune older rows. Receivers open an authenticated WebSocket at `/v1/notifications/watch`, then fetch `GET /v1/notifications` with their own bearer and `X-Gent-After` cursor. Each page contains up to 64 ordered events. On a `changed` hint, or after reconnecting, fetch from the last processed sequence. Each device keeps its own cursor. The event ID identifies a publication across retries. Future clients can consume the same inbox. Mobile push delivery requires a mobile receiver.

## Babysitter implementation plan

1. Observe managed host adapters' own turn failures and goal lifecycle. Classify known capacity, rate-limit, connection and tool-schema provider errors deterministically. Ignore arbitrary chat text, tool failures, human pauses, cancellation, approval prompts and finished goals. Require fresh matching goal and failed-turn evidence before submission.
2. Default to enabled and expose a global setting and per-chat control. Deduplicate by chat, goal and failure identity. Record a durable claim before native input. Resume the first eligible failure immediately. For subsequent failures within five minutes of the previous attempt, delay 15, 30, 60, 120 seconds, doubling to one hour. Persist the schedule across restarts and cancel obsolete work.
3. Use native goal controls or the provider's user-input mechanism for the exact conversation. Record a notification only when the host accepts resumption. Keep uncertain submissions deduplicated and respect newer user activity.
4. Store typed notification events by authenticated Gent account with a stable event ID. Keep provider diagnostics and conversation content local. Desktop delivery and a future mobile receiver share the account event identity. Verify account isolation, duplicate handling, host-specific behavior and timer boundaries with fixtures.
