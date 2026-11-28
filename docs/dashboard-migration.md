# Migrating a legacy Gent dashboard

## From the publishing chat

Read the current revision with `gent_dashboard_get` and publish a self-contained HTML document against it. A publication without an `actions` field carries forward existing button callbacks. A legacy file attachment needs to be imported by the publishing chat if its file ID is no longer available. [HTML publishing guide](dashboards.md#publish-a-dashboard)

## From an administrator's CLI

A configuration administrator can migrate an existing widget board while its publishing chat stays connected. Use the publisher UUID as `BOARD`, its current revision as `N`, and a self-contained UTF-8 HTML file of 1 to 65,536 bytes. If the board lives on another node, the requesting daemon and the publisher's carrier both need Gent 0.2.1 or later and a working direct connection.

```sh
gent --json dashboard grant "$BOARD" --expected-revision "$N" --initial-html report.html --out "$HOME/.gent-board/job.json"
gent --json dashboard get "$BOARD" --grant "$HOME/.gent-board/job.json"
```

The migration publishes the document and issues a grant for that board in one revision. The document replaces the old widgets and keeps the board's title and button callbacks in their original order. Published dashboards support up to 31 callbacks. A successful receipt includes the publisher UUID, revision and SHA-256 digest.

Gent prepares the private output file before contacting the daemon. Keep it if the reply is lost. The receipt or a successful `dashboard get` with that file confirms issuance. Retry with the same output file, HTML bytes and expected revision to recover the receipt. A different edit to the board requires a fresh read. Once the dashboard is published, use the grant to update the document. [Scheduled HTML updates](dashboards.md#scheduled-html-updates)

## Earlier dashboard formats

The following reference describes the widget and attachment formats used by older clients. Sessions with cached tool definitions can still call those tools.

### Native widget boards

For a new widget board, call `gent_dashboard_define` with an initial revision of zero.

```json
{
  "expected_revision": 0,
  "board": {
    "title": "Training run",
    "widgets": [
      {"id": "loss", "kind": "graph", "label": "Validation loss", "value": [0.9, 0.71, 0.64]},
      {"id": "epochs", "kind": "progress", "label": "Epochs completed", "max": 20, "value": 4},
      {"id": "results", "kind": "link", "label": "Open run results", "value": "https://example.org/runs/42"},
      {"id": "inspect", "kind": "button", "label": "Check latest checkpoint", "value": "Report the latest checkpoint and its validation loss."}
    ]
  }
}
```

The call returns the committed revision. To record epoch 5, call `gent_dashboard_update` with that revision and the values you want to replace.

```json
{"expected_revision": 1, "values": {"epochs": 5, "loss": [0.9, 0.71, 0.64, 0.59]}}
```

Supply the whole series for a graph and the whole list of strings for an event feed. A board can contain up to 32 widgets and 32 KiB of serialized data. Each graph can show 256 samples and each event feed can show 64 entries. Gauge and progress ranges default to 0 through 100. Use a text widget for a status line or paragraph.

### Private static HTML

Starting with Gent 0.1.8, a chat can attach a private HTML view to its dashboard. Keep the native widgets as the fallback. Import a UTF-8 file of 1 to 65,536 bytes with media type `text/html` through the chat’s usual Gent file tools. Read the current board revision, then call `gent_dashboard_attach_html` with the file ID and that revision.

```json
{"expected_revision":1,"file_id":"a2355007-c576-424a-b587-7b792af2853c"}
```

An identical retry returns the saved revision. A different write against a stale revision fails. An update, redefinition or deletion clears the attachment. To replace the HTML, import the revised file and attach its ID against the current revision.

Desktop reads the attachment locally or requests the exact board revision from the publishing carrier over Gent’s authenticated QUIC connection. Both nodes need Pro, direct transport enabled and a current advertised endpoint reachable by IP or a configured Iroh relay. The nodes must agree on the signed cluster configuration. Each read checks the chat’s current file access, expiry, UTF-8 and the complete content digest. For an unchanged document the viewer supplies its digest and the carrier returns a confirmation without the body.

The visible Dashboard tab checks every 15 seconds. An unavailable carrier or file, a helper-only or mailbox-only route, and older clients show the native widgets. The widgets, board revision and deletion still replicate through the ordinary board stream. Hosted failover retains that native board. Attach the file against its current revision on the new carrier to enable the HTML view there.

### Status lanes and paired event feeds

Use consecutive `events` widgets with `unit: "gent:lane:v1"` to show parallel work. Give each slot a permanent ID and label. The first string in its value is a tone, a colon, a space and a written state. Choose `neutral`, `info`, `success`, `warning` or `critical` for the tone. Follow the state with up to three detail strings. Keep the state and each detail on a single line. Desktop wraps long text to fit the card.

```json
[
  {"id":"lane_1","kind":"events","unit":"gent:lane:v1","label":"Lane 1",
   "value":["warning: Waiting for checkpoint","Epoch 42","Replay · slot 7","ETA 13:40 UTC"]},
  {"id":"lane_2","kind":"events","unit":"gent:lane:v1","label":"Lane 2","value":[]},
  {"id":"landed","kind":"events","unit":"gent:feed-pair:v1","label":"Landed (UTC)",
   "value":["Epoch 40 · 11:28","Epoch 41 · 12:31"]},
  {"id":"estimated","kind":"events","unit":"gent:feed-pair:v1","label":"Estimated (UTC)",
   "value":["Epoch 42 · 13:40","Epoch 43 · 14:53"]}
]
```

An empty lane value (`[]`) reserves the ID and takes up no space on a supporting Desktop. Fill or clear it with a values-only update. For example, send `{"expected_revision":1,"values":{"lane_2":["info: Starting","Epoch 43"]}}` to activate the second slot at revision 1. An unrecognized tone or malformed card displays as an ordinary event list.

Mark both feeds with `gent:feed-pair:v1` and put them next to each other in the widget array. Desktop pairs consecutive marked feeds in twos and displays an odd final feed on its own. When the board has room, the two feeds sit side by side. If three columns fit and the second feed has at least four entries and at least twice as many as the first, its entries flow down the middle column and continue at the top of the right column. On a narrow board, the feeds stack in document order. The page scrolls through every entry. In GTK, right-click either half of a split feed and choose **Select feed text…** to select across the column break, or **Copy entire feed** to copy all its entries.

For an existing board, call `gent_dashboard_get`, then `gent_dashboard_define` once with the complete board and its current revision to add the markers. Continue updating values by widget ID. Gent Desktop 0.1.7 reads these widgets as ordinary event lists, including the labels of reserved slots. Its GTK presenter also prints the unit marker after the event text.

### Metrics, charts and images

A `metric` displays the field name in bold followed by the number and its optional unit, for example **GPU temperature:** 64 °C.

```json
{"id":"temperature","kind":"metric","label":"GPU temperature","unit":"°C","value":64}
```

| Kind | Example value | How it reads |
| --- | --- | --- |
| `graph` | `[18, 24, 21, 30]` | Gent numbers samples from 1, labels the value axis with the unit, and draws a smooth spline through the samples. |
| `scatter` | `[[0.5, 18], [1.5, 19], [5, 30]]` | Each pair supplies its own x and y coordinates. Set `x_unit` for the horizontal axis and `unit` for the vertical axis. |
| `bar` | `[{"label":"Read","value":42},{"label":"Write","value":-7}]` | Compare values across categories, including values below zero. |
| `pie` | `[{"label":"GPU","value":8},{"label":"CPU","value":2}]` | Show shares of a positive total. Values can be counts or other nonnegative quantities. |
| `radar` | `[{"label":"GPU","value":80},{"label":"CPU","value":36},{"label":"RAM","value":60}]` | Compare at least three nonnegative values on a common scale, with one spoke per category. |

Scatter plots accept up to 256 points. Bar, pie and radar charts accept up to 16 categories. Use the same unit for all values in a series. For example, a scatter with `"x_unit":"s","unit":"MiB"` plots memory usage against elapsed seconds.

For an `image`, put a PNG or JPEG data URI in `value` and describe the picture in `label`. To build the value from a PNG thumbnail in Python, encode its bytes in base64.

```python
import base64
from pathlib import Path

value = "data:image/png;base64," + base64.b64encode(Path("preview.png").read_bytes()).decode("ascii")
```

The preview travels with the dashboard and counts toward the 32 KiB board limit, including base64 overhead. Use a still image up to 2,048 pixels per side and 1,048,576 pixels in total. For a larger original, place a `link` widget alongside the preview.

### Links and buttons

Use a `link` widget for a web page. Give it a label and an absolute HTTP or HTTPS URL. Clicking the label opens the page in the viewer's default browser. To point it at a different run, update the value by widget ID. Older Gent desktops show the destination as text.

If a hosted chat moves to an older carrier whose MCP schema lacks `link`, use `"kind": "text", "unit": "↗ web link"` with the same URL. This is the stored form of a link. It also lets you retry the original definition with the same expected revision after a carrier change.

Clicking a button sends its instruction as a waking message from **Gent Desktop** to the chat that published it. The recipient is the publisher’s Gent chat ID. If a replacement chat registers under the same name with a new ID, it can publish its own board. Buttons on the earlier board keep addressing the original ID. The chat handles the action under its existing permissions. If the board changed since the window displayed it, refresh before clicking again.

To change the layout, define the complete board again. To remove it, call `gent_dashboard_delete` with its current revision. On a revision conflict, call `gent_dashboard_get` for the latest board and revision, including after deletion. An identical retry of the most recent successful change returns the saved revision.
