"""Exercise the real desktop, mini and standalone dashboard pages in WebKitGTK."""
import json


# Only the native bridge and supervisor are replaced. The page entry points,
# fullscreen controls, styles, card renderer and layout all come from the client.
BRIDGE = r"""
const emit = detail => dispatchEvent(new CustomEvent("gent-message", {detail}));
const edits = [];
const inboxReads = new Set();
const sourceRows = Array.from("ABCDEFGH", agent => {
  const height = agent === "B" ? 920 : 72;
  const html = `<!doctype html><body style="margin:0"
    onload="parent.postMessage({gentBoardHeight:document.body.offsetHeight}, '*')">
    <main style="height:${height}px">Board ${agent}</main></body>`;
  return {agent, chat:"Chat "+agent, revision:1, grid_span:1,
          board:{title:"Board "+agent, html, widgets:[]}};
});
let columns = 2, rows = 0, boards = sourceRows, flags = {};
const reply = () => emit({page, rows:structuredClone(boards), grid_columns:columns, grid_rows:rows, ...flags});
window.gent = {
  ready: async () => {},
  board: async html => URL.createObjectURL(new Blob([html], {type:"text/html"})),
  releaseBoard: async url => URL.revokeObjectURL(url),
  setDashboardFullscreen: async next => emit({dashboard_fullscreen:next}),
  send: async message => {
    if (message.op === "dashboard") { setTimeout(reply, 0); return; }
    if (message === "refresh") return;
    // The main window also watches Inbox while the gallery is visible.
    // Answer only the read-only Inbox queries. A mutation must still fail this test.
    if (message.op === "human" && message.request?.action?.kind === "revision") {
      emit({page:"inbox", ticket:message.ticket, result:{revision:0, inbox:"grid-test"}});
      return;
    }
    if (message.op === "human" && message.request?.action?.kind === "settings") {
      emit({page:"inbox", ticket:message.ticket, result:{
        inbox:"grid-test", revision:0, tags:{}, chats:{}, question_replies:true,
      }});
      return;
    }
    if (message.op === "human" && ["overview","activity"].includes(message.request?.action?.kind)) {
      const action = message.request.action;
      if (action.kind === "activity")
        inboxReads.add(action.question_replies ? "replies" : action.handled ?? "recent");
      emit({page:"inbox", ticket:message.ticket, result:{inbox:"grid-test",messages:[],pending:0,unread:0}});
      return;
    }
    if (message.op === "human" && message.request?.desktop_cursor?.inbox === "grid-test"
        && message.request.desktop_cursor.through === undefined) {
      emit({page:"inbox", ticket:message.ticket, result:{previous:0}});
      return;
    }
    edits.push(message);
    if (message.op === "dashboard_grid") {
      columns = message.columns; rows = message.rows;
    } else if (message.op === "dashboard_grid_span") {
      sourceRows.find(r => r.agent === message.agent).grid_span = message.span;
    }
    setTimeout(reply, 0);
  }
};
const select = document.querySelector.bind(document);
const size = () => select("#dashboard-grid-size");
const span = agent => select('[data-agent="'+agent+'"] .board-grid-span');
const shown = n => !!(n && n.getClientRects().length && getComputedStyle(n).visibility !== "hidden");
const pageButton = direction => select('[aria-label="'+direction+' dashboard page"]');
const cards = () => [...document.querySelectorAll(".board-card")];
const visibleIds = () => cards().filter(shown).map(n => n.dataset.agent).join("");
const gridControlsVisible = () => [...document.querySelectorAll(
  '#dashboard-grid-size,.board-grid-span,[aria-label$=" dashboard page"]')].some(shown);
function readControl(n) {
  const labelledBy = (n.getAttribute("aria-labelledby") || "").split(/\s+/)
    .map(id => document.getElementById(id)?.textContent || "").join(" ");
  const name = n.getAttribute("aria-label") || labelledBy.trim() ||
    [...n.labels].map(l => l.textContent).join(" ") || n.title;
  n.focus();
  return [name, shown(n) && !n.disabled && n.tabIndex >= 0 && document.activeElement === n,
          [...n.options].map(o => o.value), [...n.options].every(o => o.label.trim() && !o.disabled)];
}
function positions() {
  const list = select(".board-list");
  const box = list.getBoundingClientRect(), css = getComputedStyle(list);
  return {width:box.width, gapX:parseFloat(css.columnGap), gapY:parseFloat(css.rowGap),
    cards:cards().filter(shown).map(n => {
      const r = n.getBoundingClientRect();
      return [n.dataset.agent, r.x-box.x, r.y-box.y, r.width, r.height];
    })};
}
"""


def check_layout(f, groups, columns):
    """Compare each card with its expected tracks and the tallest card in the preceding row."""
    layout = f.js("return positions()")
    gap_x, gap_y = layout["gapX"], layout["gapY"]
    track = (layout["width"] - (columns - 1) * gap_x) / columns
    rects = layout["cards"]
    assert [r[0] for r in rects] == [agent for group in groups for agent, _ in group], rects
    it = iter(rects)
    top = 0
    for group in groups:
        heights = []
        left = 0
        for agent, width in group:
            _, x, y, w, h = next(it)
            expected_width = track * width + gap_x * (width - 1)
            assert abs(x-left) <= 1 and abs(y-top) <= 1 and abs(w-expected_width) <= 1 and h > 0, (
                agent, (x, y, w, h), (left, top, expected_width))
            left += expected_width + gap_x
            heights.append(h)
        top += max(heights) + gap_y


def singles(*lines):
    return [[(agent, 1) for agent in line] for line in lines]


def exercise_popout(f, until, resize, fullscreen):
    def click_button(selector):
        x, y = f.js(f'''const r = select({json.dumps(selector)}).getBoundingClientRect();
                        return [r.x+r.width/2, r.y+r.height/2]''')
        f.mouse_at(x, y)
        f.input("click", "1")

    until('select("iframe")?.offsetHeight === 920', "tall standalone board loaded")
    button_boxes = '''return [...select("header").querySelectorAll("button")].map(button => {
        const r = button.getBoundingClientRect();
        const hit = document.elementFromPoint(r.x+r.width/2, r.y+r.height/2);
        return [button.ariaLabel, r.x, r.y, r.width, r.height, button.contains(hit) && !button.disabled];
    })'''
    for width in (1200, 350):
        resize(width)
        for active in (False, True):
            if active:
                fullscreen(True)
            assert not f.js("return gridControlsVisible()")
            check_layout(f, singles("B"), 1)
            assert f.js('''const bar = select("header"), r = bar.getBoundingClientRect();
                const frame = select("iframe").getBoundingClientRect();
                const heading = bar.querySelector("h2"), chat = bar.querySelector(".board-publisher"),
                      time = bar.querySelector("time");
                const refresh = bar.querySelector("button").getBoundingClientRect();
                const inHeader = n => {
                    if (!shown(n)) return false;
                    const box = n.getBoundingClientRect();
                    return box.left >= 0 && box.right <= refresh.left &&
                        box.top >= r.top && box.bottom <= r.bottom;
                };
                return document.querySelectorAll("header").length === 1 && r.top === 0 &&
                    [heading, chat, time].every(inHeader) && heading.textContent === "Board B" &&
                    chat.textContent === "Chat B" && time.dateTime === new Date(1700000000000).toISOString() &&
                    Math.abs(frame.top-r.bottom) <= 1 && frame.left === 0 &&
                    Math.abs(select(".board-bay").getBoundingClientRect().right-innerWidth) <= 1 &&
                    Math.abs(frame.right-select(".board-bay").clientWidth) <= 1'''), (width, active)
            buttons = f.js(button_boxes)
            assert [b[0] for b in buttons] == ["Request dashboard update",
                ("Exit" if active else "Enter") + " dashboard fullscreen", "Close dashboard window"], buttons
            assert all(b[2:5] == buttons[0][2:5] and b[3] > 0 and b[4] > 0 and b[5] for b in buttons), buttons
            f.js('select(".board-bay").scrollTop = 180')
            assert f.js('return select("iframe").getBoundingClientRect().top < 0')
            assert f.js(button_boxes) == buttons, (width, active)
            f.js('select(".board-bay").scrollTop = 0')
        fullscreen(False)

    f.js('boards[0].board.title="Revised board"; boards[0].revision++; boards[0].updated_at+=60; reply()')
    assert f.js('return select("header h2").textContent === "Revised board" && '
                'select("header time").dateTime === new Date(1700000060000).toISOString()')
    click_button('[aria-label="Request dashboard update"]')
    until("edits.length", "clicked the revised board's refresh button")
    assert f.js("return edits.splice(0)") == [{"op":"dashboard_refresh", "agent":"B", "revision":2}]

    # Deliver the actual invalidation event while the next scoped read is empty.
    f.js('boards=[]; emit({dashboard_invalidated:true})')
    assert not f.js('return !!select("iframe, header h2, header time, header .board-publisher")')
    buttons = f.js(button_boxes)
    assert [b[0] for b in buttons] == ["Enter dashboard fullscreen", "Close dashboard window"], buttons
    assert all(b[5] for b in buttons), buttons
    fullscreen(True)
    click_button("#close-dashboard")
    until("edits.length", "clicked Close on an empty fullscreen window")
    assert f.js("return edits.splice(0)") == [{"op":"close_dashboard_window"}]
    print("PASS standalone header, flush content, pinned controls and empty-window actions")


def exercise_grid(f, ui, wait):
    def until(condition, description):
        wait(lambda: f.js("return " + condition), description)

    def resize(width):
        f.window.resize(width, 580)
        until(f"innerWidth === {width}", f"WebKit viewport resized to {width}")
        f.js("window.resized=false; requestAnimationFrame(()=>requestAnimationFrame(()=>window.resized=true))")
        until("window.resized", "responsive layout settled")

    def fullscreen(active):
        f.js('select("#dashboard-fullscreen").click()')
        until('select("#dashboard-fullscreen").getAttribute("aria-pressed") === ' +
              json.dumps(str(active).lower()), "native fullscreen state reached the page")

    def edit(control, value, message):
        f.js(f"const n={control}; n.value={json.dumps(str(value))}; n.dispatchEvent(new Event('change', {{bubbles:true}}))")
        sent = f.js("return edits.splice(0)")
        assert sent == [message], (sent, message)
        until(f"{control}.value === {json.dumps(str(value))}", "selection reflects supervisor reply")

    def grid(columns, rows):
        edit("size()", f"{columns}x{rows}", {"op":"dashboard_grid", "columns":columns, "rows":rows})

    def width(value):
        edit('span("A")', value, {"op":"dashboard_grid_span", "agent":"A", "span":value})

    for shell in ("index.html", "tray.html", "popout.html"):
        standalone = shell == "popout.html"
        initial = ("boards=[sourceRows[1]]; columns=4; rows=2; boards[0].grid_span=3; "
                   "boards[0].updated_at=1700000000;" if standalone else "")
        page = "tray_dashboard" if shell == "tray.html" else "dashboard"
        mock = f"<script>const page={json.dumps(page)};{BRIDGE}{initial}</script>"
        html = (ui / shell).read_text().replace("</head>", mock + "</head>")
        f.web.load_html(html, ui.as_uri()+"/")
        wait(lambda: not f.web.is_loading(), shell+" loaded")
        if not standalone:
            f.js('emit({visible:true})')
        until('visibleIds() === '+json.dumps("B" if standalone else "ABCDEFGH"), shell+" received its boards")
        if shell == "index.html":
            until('[false,true,"replies","recent"].every(k=>inboxReads.has(k))',
                  "main gallery refreshed both Inbox timelines in the background")
        if standalone:
            exercise_popout(f, until, resize, fullscreen)
            continue
        resize(1200)
        assert not f.js("return gridControlsVisible()"), shell
        windowed = f.js("return positions().cards.map(r=>[r[0],r[1],r[3]])")
        fullscreen(True)

        until("shown(size())", shell+" exposes its fullscreen grid size")
        assert f.js('return size().value') == "2x0"
        name, focusable, options, labels = f.js("return readControl(size())")
        assert ('grid' in name.lower() or 'column' in name.lower()) and focusable and labels and options == [
            "2x0", "3x0", "1x0", "4x0", "2x2", "2x3", "3x2", "3x3"], (shell, name, options)
        for agent in "ABCDEFGH":
            name, focusable, options, labels = f.js(f'return readControl(span("{agent}"))')
            assert "Board "+agent in name and focusable and labels and options == ["1","2","3","4"], (agent, name, options)

        until('select(\'[data-agent="B"] iframe\')?.offsetHeight === 920', "tall iframe reported its authored height")
        check_layout(f, singles("AB","CD","EF","GH"), 2)
        assert not f.js('return shown(pageButton("Next")) || shown(pageButton("Previous"))')
        assert f.js('''const [a,b] = cards().map(n=>n.getBoundingClientRect());
            const bay = select(".board-bay");
            return b.height >= 920 && a.height < b.height - 500 && bay.scrollHeight > bay.clientHeight''')
        f.js('const bay=select(".board-bay"); bay.scrollTop=bay.scrollHeight')
        assert f.js('''const bay=select(".board-bay"), tail=cards().at(-1).getBoundingClientRect();
            return bay.scrollTop > 0 && tail.bottom <= bay.getBoundingClientRect().bottom+1 &&
              tail.top >= bay.getBoundingClientRect().top && scrollY === 0''')
        f.js('select(".board-bay").scrollTop=0')
        # Apply another window's saved preferences through a supervisor read.
        f.js('columns=3; rows=2; sourceRows[0].grid_span=2; reply()')
        assert f.js('return [size().value,span("A").value]') == ["3x2","2"]
        check_layout(f, [[("A",2),("B",1)], *singles("CDE")], 3)
        width(1)
        grid(1, 0)
        check_layout(f, singles(*"ABCDEFGH"), 1)
        grid(3, 0)
        check_layout(f, singles("ABC","DEF","GH"), 3)
        grid(4, 0)
        for n, trailing in ((2, ("BC","DEFG","H")), (3, ("B","CDEF","GH")), (4, ("","BCDE","FGH"))):
            width(n)
            first, *rest = singles(*trailing)
            check_layout(f, [[("A",n), *first], *rest], 4)

        width(1)
        # A card wider than the remaining space starts the next row. Later cards
        # must not backfill the gap ahead of it.
        edit('span("B")', 4, {"op":"dashboard_grid_span", "agent":"B", "span":4})
        check_layout(f, [*singles("A"), [("B",4)], *singles("CDEF","GH")], 4)
        edit('span("B")', 1, {"op":"dashboard_grid_span", "agent":"B", "span":1})
        for cols, rows, first, second in [
                (2, 2, ("AB","CD"), ("EF","GH")), (2, 3, ("AB","CD","EF"), ("GH",)),
                (3, 2, ("ABC","DEF"), ("GH",))]:
            grid(cols, rows)
            check_layout(f, singles(*first), cols)
            assert f.js('return shown(pageButton("Previous")) && pageButton("Previous").disabled && '
                        'shown(pageButton("Next")) && !pageButton("Next").disabled')
            f.js('pageButton("Next").focus()')
            f.input("key", "Return")
            until("visibleIds() === "+json.dumps("".join(second)), "keyboard advanced to the next page")
            check_layout(f, singles(*second), cols)
            assert f.js('return cards().filter(n=>n.hidden).map(n=>n.dataset.agent).join("")') == "".join(first)
            assert f.js('return pageButton("Next").disabled && !pageButton("Previous").disabled')
            f.js('pageButton("Previous").click()')
            check_layout(f, singles(*first), cols)

        width(2)
        check_layout(f, [[("A",2),("B",1)], *singles("CDE")], 3)
        grid(3, 0)
        assert not f.js('return shown(pageButton("Next")) || shown(pageButton("Previous"))')
        resize(680)
        check_layout(f, [[("A",2)], *singles("BC","DE","FG","H")], 2)
        resize(350)
        until('select(".board-bay").scrollWidth <= select(".board-bay").clientWidth+1', "narrow list fits the viewport")
        check_layout(f, singles(*"ABCDEFGH"), 1)
        resize(1200)
        check_layout(f, [[("A",2),("B",1)], *singles("CDE","FGH")], 3)
        grid(3, 2)
        resize(350)
        check_layout(f, singles("A","B"), 1)
        f.js('pageButton("Next").click()')
        check_layout(f, singles("C","D"), 1)
        resize(1200)
        fullscreen(False)
        assert not f.js("return gridControlsVisible()")
        assert f.js("return positions().cards.map(r=>[r[0],r[1],r[3]])") == windowed
        fullscreen(True)
        assert f.js('return [size().value,span("A").value]') == ["3x2","2"]
        check_layout(f, [[("A",2),("B",1)], *singles("CDE")], 3)
        for flags in ({}, {"pro_required":True, "example":{"board":{"title":"Example","html":"Example"}}}):
            f.js("boards=[]; flags="+json.dumps(flags)+"; reply()")
            assert not f.js("return gridControlsVisible()"), (shell, flags)
            f.js("boards=sourceRows; flags={}; reply()")
            assert f.js("return shown(size())")
        assert not f.js("return edits.length"), f.js("return edits")
    print("PASS WebKit fullscreen grid sizing, card spans, scrolling, paging, reflow and standalone layout")
