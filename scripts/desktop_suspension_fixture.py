"""Exercise foreground Nodes operations in WebKit with a synthetic supervisor."""
import json
from uuid import UUID


LOCAL, TARGET, BACKUP, DECOY, WEB, CHAT, REVIEW = (str(UUID(int=i)) for i in range(1, 8))
REVISION = 42
SUSPEND = {"kind": "suspend_node", "title": "Suspend node…", "row": True,
           "submit": "Suspend node", "confirm": "Move hosted connectors and suspend this node?"}
BRIDGE = """<script>
  const sent = [], deliver = detail => window.dispatchEvent(new CustomEvent("gent-message", {detail}));
  window.gent = {ready: async () => {}, send: async message => { sent.push(message); }};
  const query = selector => document.querySelector(selector);
  const shown = node => !!(node && node.getClientRects().length && getComputedStyle(node).visibility === 'visible');
</script>"""


def emit(f, message):
    f.js(f"deliver({json.dumps(message)})")


def load_nodes(f, ui, wait):
    page = (ui / "index.html").read_text().replace("</head>", BRIDGE + "</head>")
    f.window.resize(1100, 760)
    f.window.present()
    f.web.load_html(page, ui.as_uri() + "/")
    wait(lambda: not f.web.is_loading(), "local Nodes presenter loaded")
    f.web.grab_focus()
    emit(f, {"show": True, "tab": "status"})


def inventory(f, rows, specs):
    emit(f, {"state": "Running", "enrolled": True, "running": True,
             "nodes": {"rows": rows, "actions": specs}})


def filter_nodes(f, value):
    f.js(f"""const filter = query('[aria-label="Filter nodes"]');
        filter.value = {json.dumps(value)};
        filter.dispatchEvent(new Event('input', {{bubbles:true}}));""")


def first_row_action(f):
    f.js("""query('#nodes-directory tbody tr button[data-control="menu"]').click();
        query('#directory-menu [role="menuitem"]').click();""")


def actions(f):
    return f.js("return sent.filter(m => m.op === 'manage').map(m => m.action)")


def assert_progress(f, active, *phrases):
    bar, visible, text = f.js("""
        const bar = query('#nodes-progress'), status = query('#nodes-operation-status');
        return [shown(bar) && bar instanceof HTMLProgressElement && !bar.hasAttribute('value') &&
                bar.position === -1 && bar.getAttribute('aria-labelledby') === status.id &&
                status.getAttribute('role') === 'status', shown(bar), shown(status) ? status.innerText : ''];
    """)
    assert visible == active and bar == active, ("expected visible indeterminate progress", active, text)
    for phrase in phrases:
        assert phrase.lower() in text.lower(), (phrase, text)
    return text


def assert_terminal(f, field, message):
    emit(f, {"page": "nodes", "operation": True, field: message})
    assert_progress(f, False, message)
    emit(f, {"page": "nodes", "progress": "Delayed progress from the finished operation"})
    assert_progress(f, False, message)


def exercise_unsuspend(f, ui, wait):
    load_nodes(f, ui, wait)
    resume = {"kind": "resume_node", "title": "Unsuspend node…", "row": True,
              "submit": "Unsuspend node", "confirm": "Lift this node’s suspension? Its existing permissions will apply."}
    rename = {"kind": "rename_node", "title": "Rename node…", "row": True, "submit": "Rename",
              "fields": [{"key": "name", "title": "New node name"}]}
    specs = [rename, resume]

    def row(node, name, messaging, kinds, state="connected"):
        return {"id": node, "name": name, "revision": REVISION, "state": state,
                "messaging": messaging, "actions": kinds}

    rows = [row(TARGET, "Studio", "Suspended", ["rename_node", "resume_node"]),
            row(LOCAL, "Operator", "Active", [], "local"),
            row(BACKUP, "Studio", "Active", ["rename_node"]),
            row(WEB, "Hosted chat", "Host suspended", ["rename_node"], "hosted")]
    rows.extend(row(str(UUID(int=i)), f"Peer {i}", "Active", []) for i in range(20, 45))
    rows.append(row(DECOY, "Studio", "Suspended", ["rename_node", "resume_node"]))
    inventory(f, rows, specs)
    f.js("""document.addEventListener('contextmenu', e => {
        window.lastContext = [e.target.closest('tr')?.dataset.id, e.button, e.isTrusted];
    }, true)""")

    def click(selector, button=1):
        x, y = f.js(f"""const box = ({selector}).getBoundingClientRect();
            return [Math.round(box.left + box.width / 2), Math.round(box.top + box.height / 2)]""")
        f.mouse_at(x, y)
        f.input("click", str(button))
        return x, y

    menu = "query('#directory-menu')"
    items = "[...document.querySelectorAll('#directory-menu [role=menuitem]')]"

    def context(node, block="center"):
        cell = f"""query('#nodes-directory tr[data-id="{node}"] td')"""
        f.js(f"""window.lastContext = null; window.rowPainted = false;
            {cell}.scrollIntoView({{block:'{block}'}});
            requestAnimationFrame(() => requestAnimationFrame(() => {{ window.rowPainted = true; }}));""")
        wait(lambda: f.js("return window.rowPainted"), "selected row scrolled into view")
        point = click(cell, 3)
        wait(lambda: f.js("return window.lastContext") == [node, 2, True], "physical right-click on " + node)
        return point

    def select_item(label):
        click(f"{items}.find(item => item.textContent === {json.dumps(label)})")
        wait(lambda: f.js("return query('#dialog').open"), "opened " + label)

    requested = []
    for node, block in [(TARGET, "start"), (DECOY, "end")]:
        x, y = context(node, block)
        labels = f.js(f"return {items}.map(item => item.textContent)")
        assert labels == [rename["title"], resume["title"]], (node, labels)
        left, top, right, bottom, w, h = f.js(f"""const r = {menu}.getBoundingClientRect();
            return [r.left,r.top,r.right,r.bottom,innerWidth,innerHeight]""")
        assert 0 <= left < right <= w and 0 <= top < bottom <= h, (node, left, top, right, bottom, w, h)
        assert abs(left - x) <= 3 and abs((top if block == "start" else bottom) - y) <= 3, (
            "menu should open at the pointer and flip above the last row", node, x, y, left, top, bottom)
        if block == "start":
            # A scroll can also come from layout changes while the pointer stays still.
            f.js("query('#status').scrollBy(0,-32)")
            wait(lambda: f.js(f"return Math.abs({menu}?.getBoundingClientRect().top - {top + 32}) <= 3"),
                 "menu followed the visible cell")
            f.js("query('#status').scrollTop = query('#status').scrollHeight")
            wait(lambda: not f.js(f"return !!{menu}"), "menu closed after its row scrolled offscreen")
            context(node, block)
        select_item(resume["title"])
        assert f.js("return query('#dialog-title').textContent") == "Unsuspend node"
        assert f.js("return [...document.querySelectorAll('#dialog-body p')].map(p => p.textContent)") == [
            f"Studio\n{node}", resume["confirm"]]
        assert f.js("return document.activeElement.textContent") == "Cancel"
        if block == "start":
            f.input("key", "Return")
            wait(lambda: not f.js("return query('#dialog').open"), "default Cancel closed Unsuspend")
            context(node, block)
            select_item(resume["title"])
            click("query('#dialog-buttons button:not([type=submit])')")
            wait(lambda: not f.js("return query('#dialog').open"), "explicit Cancel closed Unsuspend")
            assert actions(f) == []
            context(node, block)
            select_item(resume["title"])
        else:
            # Keep the dialog open across a membership refresh and reorder.
            inventory(f, [{**r, "revision": REVISION + 1} for r in reversed(rows)], specs)
        click("query('#dialog-buttons button[type=submit]')")
        requested.append({"kind": "resume_node", "id": node, "at_revision": REVISION})
        wait(lambda: actions(f) == requested, "original suspended member and revision submitted exactly once")
        assert_progress(f, True, "Studio", node, "Requesting that the cluster lift the suspension")
        notice = f"Awaiting cluster confirmation. Request {REVIEW}." if block == "start" else "Suspension lifted."
        assert_terminal(f, "notice", notice)
        assert_progress(f, False, "Studio", node, notice)

    for node in (BACKUP, WEB, LOCAL):
        context(node)
        labels = f.js(f"return {items}.map(item => item.textContent)")
        assert labels == ([] if node == LOCAL else [rename["title"]]), (node, labels)
        f.input("key", "Escape")
        wait(lambda: not f.js(f"return !!{menu}"), "closed row menu")

    # The usual primary-button menu still opens the standard action for this row.
    trigger = f"""query('#nodes-directory tr[data-id="{BACKUP}"] [data-control=menu]')"""
    f.js(f"{trigger}.scrollIntoView({{block:'center'}})")
    click(trigger)
    wait(lambda: f.js(f"return !!{menu}"), "opened ordinary row menu")
    select_item(rename["title"])
    assert f.js("return query('#dialog-body p').textContent") == f"Studio\n{BACKUP}"
    assert f.js("return query('#dialog-body input').value") == "Studio"
    f.input("key", "ctrl+a")
    f.input("type", "Renamed peer")
    f.input("key", "Return")
    renamed = {"kind": "rename_node", "id": BACKUP, "name": "Renamed peer"}
    wait(lambda: actions(f) == [*requested, renamed], "ordinary Rename submitted for the active row")
    print("PASS WebKit right-click Unsuspend, first/last row placement, default Cancel, exact member/revision and ordinary Rename")


def exercise_suspension(f, ui, wait):
    load_nodes(f, ui, wait)
    names = {LOCAL: "Operator", TARGET: "Studio", BACKUP: "Backup", DECOY: "Studio"}
    rows = [{"id": node, "name": names[node], "revision": REVISION,
             "state": "local" if node == LOCAL else "connected",
             "actions": [] if node == LOCAL else ["suspend_node"]}
            for node in (LOCAL, DECOY, BACKUP, TARGET)]
    inventory(f, rows, [SUSPEND])
    filter_nodes(f, "studio")
    row_ids = "return [...document.querySelectorAll('#nodes-directory tbody tr')].map(r => r.dataset.id)"
    assert f.js(row_ids) == [DECOY, TARGET], "filter must keep both same-name remote nodes"
    f.js("""query('#nodes-directory th[data-key="id"] button').click()""")
    assert f.js(row_ids) == [TARGET, DECOY], "sort must reverse the two matching rows"
    first_row_action(f)
    assert f.js("return query('#dialog-body p').textContent") == f"Studio\n{TARGET}"

    # Refresh while the confirmation is open. The action belongs to the row originally selected.
    inventory(f, [{**row, "revision": REVISION + 1} for row in reversed(rows)], [SUSPEND])
    submit = "query('#dialog-buttons button[type=submit]').click()"
    f.js(submit)
    expected = {"kind": "suspend_node", "id": TARGET, "at_revision": REVISION}
    assert actions(f) == [expected], "submitted a different node or revision"
    assert_progress(f, True, "Studio", TARGET, "Checking hosted web connectors")
    stage = "Verifying standby readiness for Connector…"
    emit(f, {"page": "nodes", "progress": stage})
    assert_progress(f, True, stage)
    emit(f, {"page": "nodes", "error": "Could not refresh the node directory."})
    assert_progress(f, True, stage)
    inventory(f, rows, [SUSPEND])
    assert_progress(f, True, stage)

    # Native review text carries signed route and readiness. The presenter pairs it
    # with the target and preserves the separate lines in the recovery decision.
    detail = (f"Connector ({WEB}) is now hosted by Backup ({BACKUP}). "
              f"Gent could not confirm the handoff from Studio.\n"
              f"Gent could not verify the handoff with the bridge.\n  Chat Sample ({CHAT})")
    reply = {"page": "nodes", "operation": True, "review_id": REVIEW, "review_target": TARGET,
             "review_target_name": "Studio", "review_text": detail,
             "notice": "Suspension is waiting for your decision. Completed moves are retained."}
    emit(f, reply)
    assert_progress(f, False, "waiting for your decision")
    emit(f, {"page": "nodes", "progress": stage})
    assert_progress(f, False, "waiting for your decision")
    assert f.js("return query('#dialog').open")
    assert f.js("return [...document.querySelectorAll('#dialog-body p')].map(p => p.textContent)") == [
        f"Node Studio ({TARGET})", detail
    ], "recovery dialog lost the selected identity or the remote hosting/readiness details"
    assert f.js("return document.activeElement.textContent") == "No, keep node active"
    f.input("key", "Return")
    wait(lambda: not f.js("return query('#dialog').open"), "default No closed recovery")
    decision = {"kind": "decide_suspension", "review_id": REVIEW, "suspend": False}
    assert actions(f) == [expected, decision], "default action must decline exactly this review"
    emit(f, {"page": "nodes", "progress": stage})
    assert_progress(f, True, "Studio", TARGET, "Closing the suspension review")
    assert_terminal(f, "notice", "Suspension cancelled. Completed moves are retained.")

    # A new review explicitly accepted by the operator can finish with a multi-line error.
    first_row_action(f)
    f.js(submit)
    next_review = str(UUID(int=8))
    emit(f, {**reply, "review_id": next_review})
    f.js("query('#dialog-buttons button:last-child').click()")
    assert actions(f) == [expected, decision, expected, {**decision, "review_id": next_review, "suspend": True}]
    assert_progress(f, True, "Studio", TARGET, "Applying the suspension")
    assert_terminal(f, "error", f"Could not suspend Studio ({TARGET}).\nMoved Connector ({WEB}) to Backup ({BACKUP}).")
    print("PASS WebKit Nodes row selection, named recovery and remote route, default No and suspension progress")


def exercise_web_move(f, ui, wait):
    load_nodes(f, ui, wait)
    other_web, second_chat, unrelated_chat, first_review, second_review = (
        str(UUID(int=i)) for i in range(9, 14)
    )
    move = {"kind": "preview_web_move", "title": "Move web connector…", "row": True}
    rename = {"kind": "rename_node", "title": "Rename node…", "row": True}
    rows = [{"id": node, "name": name, "revision": REVISION,
             "state": "local" if node == LOCAL else "connected", "actions": []}
            for node, name in [(LOCAL, "Operator"), (TARGET, "Studio"), (BACKUP, "Backup")]]
    for node, name in [(other_web, "Calendar"), (WEB, "Support")]:
        rows.append({"id": node, "name": name, "revision": REVISION, "state": "web",
                     "host": "Studio", "actions": [rename["kind"], move["kind"]]})
    inventory(f, rows, [rename, move])
    chats = [{"id": CHAT, "name": "Day shift"}, {"id": second_chat, "name": "Night shift"}]
    unrelated = {"id": unrelated_chat, "name": "Calendar appointments"}
    emit(f, {"page": "chats", "rows": [
        {**chat, "state": "Registered", "node": "Calendar" if chat == unrelated else "Support"}
        for chat in [*chats, unrelated]
    ]})
    filter_nodes(f, "support")
    preview_action = {"kind": "preview_web_move", "id": WEB, "at_revision": REVISION}
    preview = {"connector": {"id": WEB, "name": "Support"}, "host": {"id": TARGET, "name": "Studio"},
               "destinations": [{"id": LOCAL, "name": "Operator"}, {"id": BACKUP, "name": "Backup"}],
               "chats": chats}

    def choose(review):
        f.js("""query('#nodes-directory tbody tr button[data-control="menu"]').click();
            [...document.querySelectorAll('#directory-menu [role="menuitem"]')]
                .find(item => item.textContent === 'Move web connector…').click();""")
        assert actions(f)[-1] == preview_action
        assert_progress(f, True, "Support", WEB, "Loading eligible destinations")
        emit(f, {"page": "nodes", "operation": True, "move_preview": {**preview, "review_id": review}})
        assert f.js("return query('#dialog').open")
        assert_progress(f, False)
        chooser = f.js("return query('#dialog-body').innerText")
        for value in ("Support", WEB, "Studio", TARGET):
            assert value in chooser, (value, chooser)
        listed = f.js("return [...query('#move-chats').children].map(item => item.innerText)")
        assert sorted(listed) == sorted(f"{chat['name']} ({chat['id']})" for chat in chats), listed
        assert unrelated["name"] not in chooser and unrelated["id"] not in chooser, chooser
        options = f.js("return [...query('#move-destination').options].map(o => [o.value, o.text])")
        assert options[0][0] == ""
        assert sorted(options[1:]) == sorted([[LOCAL, f"Operator ({LOCAL})"], [BACKUP, f"Backup ({BACKUP})"]])
        assert f.js("return query('#move-destination').value === '' && query('#dialog-buttons [type=submit]').disabled")
        f.js(f"""const select = query('#move-destination'); select.value = {json.dumps(BACKUP)};
            select.dispatchEvent(new Event('input', {{bubbles:true}}));
            select.dispatchEvent(new Event('change', {{bubbles:true}}));""")
        assert f.js("return !query('#dialog-buttons [type=submit]').disabled")

    choose(first_review)
    f.js("""[...query('#dialog-buttons').children].find(b => b.textContent === 'Cancel').click()""")
    assert not f.js("return query('#dialog').open")
    assert actions(f) == [preview_action], "cancelling after selecting a destination applied a move"
    assert_progress(f, False, "Support", WEB, "Move cancelled")

    choose(second_review)
    f.js("query('#dialog-buttons [type=submit]').click()")
    assert actions(f) == [preview_action, preview_action,
                          {"kind": "move_web", "review_id": second_review, "destination": BACKUP}]
    assert_progress(f, True, "Support", WEB, "Backup", BACKUP, "starting the move")
    stage = "Checking readiness on Backup before activating Support…"
    emit(f, {"page": "nodes", "progress": stage})
    assert_progress(f, True, stage)
    assert_terminal(f, "notice", f"Moved Support ({WEB}) to Backup ({BACKUP}).\n  Chat Day shift ({CHAT})")
    print("PASS WebKit manual move chooser, connector chats, destination, cancel and move progress")
