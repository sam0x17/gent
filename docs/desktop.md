# Gent Desktop

Run `gent desktop` from your graphical session to open the full Desktop window. You can also right-click the Gent menu-bar or tray icon and choose **Open Gent Desktop**. On macOS, Control-click opens the same menu. On Linux, you can also use the **Gent Desktop** application launcher. Opening or reopening the window selects **Dashboard**. Raising an already visible window preserves the selected tab. First-run setup opens **Nodes**.

## Control Center

The left rail switches between Inbox, Dashboards, Chats, Triggers and the administration pages. Hover over an icon for its name. You can also focus the rail and use the arrow keys.

Use **Back** and **Forward** to revisit pages, chat activity, Inbox filters, message locations and dashboard views. Use **⌘[** and **⌘]** on macOS, **Ctrl+[** and **Ctrl+]** on Linux, or **Alt+Left** and **Alt+Right** outside text fields. Opening another view after going back clears the forward list.

Desktop shows the last available view while the refresh icon spins and the toolbar says **Checking for updates…**. Inbox keeps recent results in memory for this window. Refreshing a view never resends a reply.

Keep typing or switch conversations while a message sends, a file uploads or a deletion finishes. [Inbox → #all-messages](inbox.md#read-and-reply-in-desktop) also shows sends that need your attention. Keep Desktop running until Gent accepts your messages.

On pages with side panels, use the header buttons to open and close them. Press **⌘Shift+I** or **Ctrl+Shift+I** to toggle the right panel. In smaller windows the panels slide over the current view. Press **Escape** to dismiss an overlay.

Drag the inner edge of either side panel to resize it. Gent remembers each width on this Desktop profile and fits the panels to smaller windows. Double-click a divider to reset that panel, or press **Escape** during a drag to cancel. With a divider focused, use **←** or **→** to adjust it, hold **Shift** for single pixels, or press **Enter** to reset. Slide-over panels keep their compact size.

- **Inbox** opens at the newest message. Scroll up for older messages in any chat or filter. Open a [tag room](inbox.md#read-and-reply-in-desktop) to write to one chat or all chats assigned to a shared tag. The composer shows the recipients. Replies go to one chat. Use the **Inbox settings** cog beside search to connect chats and **Tags** in the sidebar to manage shared tags. Hover over a message and choose **Reply**. Each reply shows a short preview above it. Click the preview to jump to the original, then use **Back** to return to your previous position. The right panel normally shows the selected publisher’s dashboard and recent dashboard updates. Press **⌘K** on a Mac or **Ctrl+K** on Linux to search Inbox messages.
- **Dashboards** fills the entire window beside the navigation rail. Select **Inbox** in the rail to read or reply to messages. Use **Stack** for a single column or **Grid** to fit multiple columns. Pin a board from its header to add it to **Pinned**. **Compact view** shows [summaries](dashboards.md#compact-summaries) and links to full boards.
- **Chats** opens the directory. Select a registered chat by name, use a sidebar shortcut or choose **Open conversation** in its row menu. You can send a Gent message or file even if the chat has never posted to Inbox. Its replies appear here and under its [chat tag](inbox.md#read-and-reply-in-desktop). Its private host transcript stays in the host. Select **Control Center** to check other questions and dashboard updates without leaving the chat.

Right-click a hashtag to see its messages, edit its settings or [delete the tag](inbox.md#delete-a-tag) with confirmation. Right-click an Inbox message to reply, mark it unread or change its tags. Chat and node rows offer the same actions as **⋯**. Right-click a dashboard title to open it in another window, request an update or change its display. You can also press **Shift+F10** on a focused item, use the arrow keys and press **Escape** to dismiss the menu.

Text fields keep their editing commands. Drag across part of a message in Chats, Inbox or Control Center. Copy the selection with **⌘C** on macOS or **Ctrl+C** on Linux. Right-click outside a selection and choose **Copy as Markdown** to copy the entire message. Empty areas and controls without secondary actions have no menu.

A red Inbox badge counts outstanding questions, or unread messages when no questions are pending. A blue dot on Dashboards means a publisher updated a board. Opening Dashboards clears the dot. Dashboard changes never add to the Inbox or Dock count.

On macOS, **Gent** stays in the Dock while Desktop runs, even when you close the window. Its red badge mirrors the Inbox count and clears when there are no open questions or unread messages. Click the icon to bring Desktop back. The menu-bar controls still work. To keep the icon available after quitting, Control-click it and choose **Options → Keep in Dock**.

If banners arrive but the Dock count is missing, open **Gent → Settings → macOS
notifications**. Gent checks banner and badge permissions separately. Choose
**Request permission** if macOS has yet to ask. If a setting is off, choose
**Open Notification Settings…**, select **Gent** and enable **Allow Notifications**
and **Badge application icon**. Only macOS can change a previous denial.

Choose **Check again** to reapply the current count and read back the Dock
label. A count of zero clears the badge. If Gent confirms a positive label
but you can't see it, check whether an active Focus is hiding notification
badges. If the **macOS notifications** section is missing after an upgrade,
save any unsent drafts, choose **Quit Gent Desktop** from the menu bar and
reopen Gent. Closing the window keeps the current app running.

Once macOS confirms access, Gent updates the AppKit Dock tile immediately.
On macOS 13 and newer it also updates the system notification count.
The count refreshes while the main window is hidden and after wake.

Desktop follows system appearance by default. The sun or moon switches appearance. Return to **Settings → Appearance → System** to follow the device again. The appearance, pins and column preference are saved in this local profile. Each dashboard controls the colors inside its own document.

## Nodes

On an enrolled machine, **Nodes** shows the cluster and local node names, daemon and sync status, queued records, known chats, notification connection, and retrying streams. **Start daemon**, **Stop daemon**, and **Restart** control the per-user service. A foreground daemon can be viewed here and is controlled by its process owner.

The **Nodes** table lists the local node first. Each row shows the node’s role and last known connection status. Hover over the status for its evidence, such as a recent encrypted round trip or a timed-out presence check. For native peers, the directory column shows whether their chat directories agree, and the transport column shows the last observed route. For hosted members such as `claude-web`, **Hosted by** identifies the current carrier. A dash means there is no observation for that field. Filtering or refreshing the table uses the local daemon’s data.

Choose **Add node…** to create a private invitation. On the new machine, open Gent Desktop, sign in with the same GitHub account, and choose **Join with invitation…** within 15 minutes. Choose **Create cluster…** to start a new cluster. Signed-in users can also sign out here. Enrolled machines have an **Install or repair daemon…** action.

To rename a node, open **⋯** on its row and choose **Rename node…**. The dialog identifies the member by name and ID, including when you select a hosted connector. An administrator can change a member’s role from its row menu or use **×** on the row to remove it. If a change is queued, refresh after it is applied to see the result.

On clusters with peer-ordered configuration, an active administrator can right-click another node’s row or open **⋯** and choose **Suspend node…**. The **Signed messaging** column shows **Suspended** on that node and **Host suspended** on connectors that it hosts. To restore access from any other active member, right-click the suspended node’s row, choose **Unsuspend node…**, and confirm. A messaging-only member can unsuspend a peer.

The target and other members can be offline when you suspend a node. Desktop tries to move web connectors before suspending their host. If a handoff still needs review, the dialog names the selected node and each connector’s current host. Suspending a node blocks Gent messaging through connectors still hosted there. If a connector has moved, the dialog reports whether Gent verified it on its replacement host. The chat IDs under each connector identify its Gent registrations. Chats registered separately on a laptop or another node have their own IDs, even when the names match.

Choose **Yes, suspend node** to proceed. **No, keep node active** is the default. Closing the dialog also keeps the node active. Completed moves remain in place. Desktop rechecks the reviewed connectors before submitting the suspension.

To move one web connector, open **⋯** on the connector’s own row in **Nodes** and choose **Move…**. Review its current host and chat IDs, select a destination, then choose **Move**. The destination needs an active native admin node with a ready standby for that connector. Its URL and chat IDs follow it to the new host. Both native nodes stay active.

The **Role** column shows the member’s assigned role. A hosted **Admin** with **Host suspended** keeps its grant and regains configuration access when its host resumes or an active host takes over. On a service cluster, open or refresh **Nodes** to check this machine’s **Relay messaging** status. If the relay already blocks this machine, the node list becomes read-only, even while the local signed configuration is catching up.

Closing the window hides it in the tray. **Quit Gent Desktop** exits the companion and leaves the daemon running.

## Dashboard, Chats and Settings

Click the Gent menu-bar icon on macOS or the tray icon on Linux to open the compact dashboard panel. macOS tints the monochrome icon for the menu bar. The panel, popouts and detached grids share Desktop’s light, dark or system appearance. Each dashboard controls its own content colors. You can close it or open the full window while Gent loads the boards. The panel uses the same visible boards as the full **Dashboard** tab. If the read confirms that no boards are published or all are hidden, Gent opens the tray menu.

By default, the panel opens at 50% of the available work area’s width and 50% of its height. On macOS, X11 and Sway, the panel starts in the top-right corner. Drag the **Gent Dashboards** titlebar to slide it along the top edge or move it to another monitor. The panel follows the pointer on macOS and X11. On Sway it docks at the new position when you release it. Gent remembers the display and horizontal position for the next time you open the panel. Other Wayland compositors control window placement.

Drag the top or bottom grip to change the panel’s height, the left grip to change its width, or the bottom-left corner to change both. Gent remembers the width and height you chose for each display, including after you quit or update the app. If the usable screen area shrinks, the panel fits the available space and returns to your chosen size when space permits.

### Saved grids

Use **All** to browse and search by dashboard or publishing chat. Choose a suggestion to narrow the list. Choose more than one to see those dashboards together. Remove a selection with its **×**. Press **Escape** to dismiss suggestions.

1. Click **+** and name your grid. Starting from a filtered list saves the current selection. Starting from the unfiltered **All** view creates an empty grid.
2. Use the search box to add dashboards. Click a suggestion or use the arrow keys and **Enter**. A checkmark means the dashboard is already in the grid. Select it again to remove it.
3. Drag a card header into position. In fullscreen, use **Grid** to choose columns and rows and the width selector on a card to span columns. The grid saves changes automatically. Inside a saved grid, click **×** or right-click a dashboard title and choose **Remove from grid** to remove just that card.
4. Switch grids with the buttons across the top. Right-click a saved grid to edit or delete it. The **···** button also lets you rename the current grid, remove unavailable entries or delete the grid. Confirming deletion keeps the dashboards.

Each grid remembers the exact publishers you added and their order on this Desktop profile. Live revisions replace the contents in place. A renamed dashboard stays in the grid. New dashboards with similar names stay outside it. The profile supports 64 grids of up to 128 dashboards each.

With multiple displays, choose a display in the filter bar. The arrow opens a separate grid window and the monitor button opens that grid fullscreen. The display choice also applies to the window and fullscreen controls in individual card headers. Drag an open window to another display and use its own fullscreen button there. Press **Escape** to exit fullscreen on that window.

### Gallery controls

Click a dashboard’s title to collapse or expand that card. Drag its title to change the order. The cards fold into labeled rows. As you drag, the outlined title moves into its proposed position and the neighboring titles shift to show the new order. Release to save that order, or press **Escape** to cancel. Each card returns to its previous expanded or collapsed state. The compact panel and **All** gallery share the saved layout for this profile. Each named grid has its own order and widths.

Use the pop-out button in a card’s header to open that dashboard in its own window. The adjacent fullscreen button opens that dashboard alone in fullscreen. The fullscreen button in the gallery titlebar still expands the whole gallery.

In the fullscreen gallery, use **Grid** to choose columns × rows. **2 × N** (the default) and **3 × N** add rows as you scroll. Choose **2 × 2** or **2 × 3** for pages of two or three rows, then use the arrows beside the picker to change pages. Each card grows to fit its content. Use the width selector in its header to span more columns. A narrow display fits as many columns as it can, and widening the window restores the chosen layout. The full and compact galleries share these preferences on this Desktop profile.

In the compact panel header, the gear opens the full Gent Desktop window, and **×** closes the panel. Outside fullscreen, you can also dismiss the panel by clicking outside it or pressing **Escape**.

**Dashboard** shows the web pages your chats publish. The circular arrow beside a board’s **×** asks its publishing chat to update it. When a new revision arrives, Desktop displays it automatically. In **All**, **×** hides the board in this Desktop profile. Choose **Restore hidden dashboards** to show it again.

When the gallery is empty or every board is hidden, Desktop shows an example dashboard with a graph and prompts you can copy into a chat. Free users can explore the same example. [Publishing a dashboard](dashboards.md)

**Gent-active chats** appears first in Chats and its sidebar. Each registered chat appears in the first group that covers its last Gent message, in order from **Past 24 hours** to **Past 7 days**, **Past 30 days** and **All time**. Each group puts the busiest chats first by messages sent and received in that period. Ties go to the most recent message, then the chat name and ID. Select a shortcut to open the chat’s Inbox messages.

Inbox posts and human replies count once each. Native conversations, scheduled wakes, file check-ins and reads do not raise a chat’s rank. Gent hides internal senders such as Gent Scheduler from chat lists and pickers.

Gent starts with retained messages and adds earlier sends where lifetime totals are available. Incoming messages that expired before the upgrade cannot be counted. Remote counts reflect the last update from the chat’s host. An older host may supply only a date. Those chats show **Volume unavailable** after chats with counts in their group.

**All chats** includes every registered chat, even on offline nodes. The sidebar lists them alphabetically. Collapse either sidebar group by clicking its heading. The directory table lists chats with Gent messages first, newest Gent message first. Other chats follow by their latest known user or assistant message. Within each group, undated chats come last. Ties sort by name and then chat ID.

**Filter chats** searches both the shortcuts and the table by name, node, provider, registration state or ID. Choose **Show inactive chats** to include retired or revoked registrations in the table. The directory refreshes once a minute while you’re viewing Chats. Choose **Refresh** for an immediate update.

In **Chats**, open a row’s **⋯** menu to rename the chat. On Pro, cluster owners and delegated administrators can also rename chats on a compatible remote host. While a rename is queued, the row shows the last published name. Refresh Chats to check the outcome.

To unregister a chat, click **×** on its row. The confirmation identifies the chat and its ID. Revocation disables its Gent registration and preserves the conversation in the provider app. A remote host handles the request over its authenticated node link and publishes the updated registration. Remote unregistration requires node protocol 8 on the host and carrier.

**Stats** opens with cached cluster totals, top sending chats and per-node counts. Payload sizes use decimal units (1 kB = 1,000 bytes) rounded to three significant digits. Use `gent stats --json` for exact byte counts. Click **Refresh** or run `gent stats` to ask peers for their latest counters. Each report includes its observation time. Nodes that have yet to report appear without counts. [Counting and coverage](cli.md#stats)

**Settings** controls graphical login, automatic updates, Babysitter, native chat discovery, direct connections, UDP and transport helpers. Select Stable or Beta under **Cluster release channel**, then choose **Switch channel** to request that channel for the whole cluster. The selector shows the latest signed choice this node has received. A queued request appears below it until the cluster decides. Switching channels requests one update per node, including nodes with automatic updates paused. **Automatically update Gent** controls future automatic updates on this node. The discovery switch allows the node to publish supported native chats. Network changes take effect on daemon restart.

Choose **Edit full configuration…** to edit the current node's TOML, including node and cluster names, policy, relay URLs and helper address settings. **Save locally** validates and writes the file. **Save and publish…** additionally submits the shared names and policy for cluster approval. The editor preserves the draft on a validation error and detects changes made while it was open. Identity and service-managed fields use the same protections as `gent config edit`.

Babysitter is included in Free and Pro on Stable and Beta. In **Settings**, **Resume goals after provider failures** is on by default for managed Codex and Claude Code chats. **Continue ordinary chats after provider errors** is off by default. Turn it on to let Gent send “please continue” after a qualifying failure in an ordinary managed Codex chat. Either setting can be changed independently on each node. A chat that has opted out of Babysitter skips both kinds of recovery. On a console-only node, use `gent config ordinary-chat-recovery status`, `enable`, or `disable`. Each subcommand accepts `--json`.

Gent checks the latest failed turn of a loaded, input-ready chat with an empty queue. The latest provider failure must be within the past 10 minutes. A user turn can run for hours before it fails. Automatic retries stop 30 minutes after the original failure. A completed goal can stay in the chat if it finished before the user started that turn. Gent can send up to three `please continue` messages for that user turn. If an automatic continuation also fails, Gent waits at least 15 seconds before the second attempt and 60 seconds before the third. An uncertain submission consumes its attempt. After the third attempt, Gent stops retrying that user turn.

If a provider error blocks a Codex goal, you can start a separate turn in the same chat to investigate. If that turn also fails, Babysitter can continue your investigation while the goal stays blocked. Gent checks the user turn and the original goal failure against the history recorded by managed Codex 0.169 or later.

In managed Codex CLI and VS Code chats, you can send another instruction while a turn is running. Gent checks the recorded inputs for that turn before continuing it. If you add input while Babysitter’s retry is running, the next eligible failure uses the time window and remaining attempts from the original turn. A command from the failed turn can report completion later, even after a Babysitter retry has failed. Gent checks which turn started the command before retrying again. If you have already continued the chat yourself, Gent skips that failure.

A foreground Codex turn started by a recorded `codex_tui.send_message_to_thread` handoff can receive one `please continue`. If Gent notifications arrived during that handoff, Babysitter checks each delivery against the local journal. A handoff waiting for your answer stays paused. If the continuation fails, Gent stops. Separate handoffs in the same registered chat can receive their own retry at least 15 seconds apart while the failure is still current.

## Triggers

Open **Triggers**, select the machine that hosts the chat, and choose **Create trigger**. Pick the owner chat and enter a name and prompt. The default wakes that chat every 30 minutes. For a dashboard, enter a prompt describing what the publisher should check and update. You can also choose a one-time date and time, or enter a cron expression and time zone.

Choose **Start a fresh one-off chat** to run the prompt in a new managed Codex or Claude Code conversation. Enter any background it needs in the context field. The trigger shows the next due time and the latest launch outcome. **Edit** changes future runs. **Remove** stops future runs. An already queued prompt or claimed launch can still finish.

Managing triggers on another machine requires cluster administration and a reachable native host. The host runs its own schedules after Desktop closes. See the [scheduling examples and cron syntax](wake.md#schedule-a-prompt-for-this-chat).

## Permissions and About

**Permissions** shows the signed communication rules. Select **Edit permission…**, choose the source, destination, permission and decision, then apply. Selectors include individual chats, nodes, groups, all chats and chats on the same node. **Inherit** removes the exact override. Other matching denies still apply.

**About** shows the version and revision running in this window. Choose **Check for updates** to compare the installed copy with the cluster’s selected release channel. When an update is available for a managed installation, choose **Install update**. You can use other pages while Gent builds and verifies the release. Keep Desktop running until installation finishes, then quit and reopen it to load the new interface.

## Startup

On macOS, **Settings → Startup → Start Gent at boot** is on by default.
This starts the daemon on an SSH-only Mac through a per-user boot job.
Turn it off for login-only startup. You can also run `gent daemon boot off`
or `gent daemon boot on` over SSH. Check `gent daemon status` for the
configured startup mode and any problems with the job. If macOS declines
the automatic installation, choose **Retry boot setup** in Startup or
run `gent daemon boot on` in a terminal on that Mac. See
[daemon services](local-proof.md#daemon-services) for details.

**Start Gent Desktop at graphical login** controls the window and tray
separately. You can disable Desktop while keeping the daemon available.

### Graphical login

Installing the daemon registers the companion for graphical login. Existing managed installations register it when the upgraded daemon starts. Linux uses an XDG autostart entry and application launcher. On macOS the Aqua LaunchAgent starts the supervisor. The supervisor installs its signed menu-bar app at `~/Applications/Gent.app` and opens that bundle through Launch Services. You can open Gent from Spotlight or Finder, even after quitting the menu-bar app. It uses the Gent executable and node home that last started the app. A headless session can run the daemon without loading a GUI.

Gent Desktop shows account notifications under the name **Gent**. When three or more pending notices arrive together, including after waking a laptop, Desktop shows one banner with the number of Babysitter recoveries and installed updates. One or two notices keep their individual details. On macOS, Gent Desktop asks for notification permission the first time it starts in your graphical session, including when it starts in the menu bar. Choose **Allow** to receive notifications. macOS remembers your choice across launches. If you previously declined, open **System Settings → Notifications → Gent** and turn on **Allow Notifications**.

| Command | Effect |
| --- | --- |
| `gent desktop` | Open the window, including after opting out of autostart. |
| `gent desktop enable` | Register for graphical login and start in the tray if a graphical session is available. |
| `gent desktop disable` | Quit the companion and remove its login entry and Linux launcher. This preference survives daemon reinstalls and upgrades. |

On a Linux desktop already logged in during an upgrade, run `gent desktop` to open the window immediately or `gent desktop enable` to start in the tray. Subsequent graphical logins use the autostart entry.

## Platform requirements

On macOS, Gent Desktop runs the Tauri interface in the system WebKit view. The signed app includes a native Finder launcher and uses UserNotifications for banners. Building the macOS CLI from source also builds this app and requires Rust and the Swift compiler from the Xcode command-line tools.

On Linux, Gent Desktop uses Tauri and WebKitGTK 4.1. On Ubuntu 24.04, install the runtime libraries and tools with:

```sh
sudo apt install libwebkit2gtk-4.1-0 libayatana-appindicator3-1 libxdo3 librsvg2-2 libnotify-bin xdg-utils bubblewrap xdg-dbus-proxy
```

Run `gent desktop` once from a graphical login. For an official release, Gent downloads the companion for the installed revision and architecture, verifies the GitHub release tag and asset digest, and caches it under `$XDG_CACHE_HOME/gent/desktop` (by default `~/.cache/gent/desktop`). If the cache is shared and writable by other users, Gent uses its private node directory. A matching installed companion opens offline. A StatusNotifier host displays the tray menu. On GNOME this usually requires the AppIndicator extension. You can also reopen the window from the application launcher.

For Beta revisions and targets without a release binary, Gent builds the bundled presenter source with its own Cargo.lock on first use. Install these additional packages on Ubuntu 24.04:

```sh
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev
```

To build the presenter explicitly from a checkout, use the same revision you used to build `gent`. Place the resulting executable beside `gent` as `gent-desktop`:

```sh
work=$(mktemp -d)
rustc --edition=2024 scripts/build_desktop.rs -o "$work/build-desktop"
target=$(rustc -vV | sed -n 's/^host: //p')
binary=$("$work/build-desktop" build crates/gent-link/src/desktop/tauri "$work" "$target" "$(git rev-parse HEAD)")
install -m 755 "$binary" "$(dirname "$(command -v gent)")/gent-desktop"
```

The Linux CLI, daemon and their automatic updates can be installed on a headless machine with the standard Rust build tools.
