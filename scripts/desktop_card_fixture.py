#!/usr/bin/env python3
"""Exercise the shared card renderer in ephemeral WebKitGTK under the desktop CI Xvfb."""
import json
from pathlib import Path
import subprocess
import time

from desktop_grid_fixture import exercise_grid
from desktop_suspension_fixture import exercise_suspension, exercise_unsuspend, exercise_web_move

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2

UI = Path(__file__).resolve().parents[1] / "crates/gent-link/src/desktop/tauri/ui"
PAGE = """<!doctype html><meta charset="utf-8">
<link rel="stylesheet" href="style.css"><link rel="stylesheet" href="dashboard.css">
<style>#clip{overflow:auto;height:350px;margin:24px}#dashboard-content{height:480px}</style>
<button id="dashboard-fullscreen" style="position:fixed;right:0;top:0">Fullscreen</button>
<div id="bridge-error" hidden></div><div id="clip"><div style="height:64px"></div>
<div id="dashboard-content"></div><div style="height:120px"></div></div>
<script>
const issued=[], released=[], calls=[], opened=[], tracking=[];
let pointer;
document.addEventListener("pointerdown",event=>{pointer=event.pointerId},true);
let held, fullscreenClicks=0;
document.getElementById("dashboard-fullscreen").onclick=()=>{fullscreenClicks++};
window.gent={
  send: async message => {calls.push(message)},
  setDashboardReordering: async active => {tracking.push(active)},
  openDashboard: async (...args) => {opened.push(args)},
  releaseBoard: async url => {released.push(url); URL.revokeObjectURL(url)},
  board: async html => {
    const url=URL.createObjectURL(new Blob([html],{type:"text/html"}));
    issued.push(url);
    if(html.includes("hold-open")) await new Promise(resolve=>{held=resolve});
    return url;
  }
};
</script>
<script src="ui.js"></script><script src="menu.js"></script><script src="dashboard_order.js"></script><script src="dashboard_grid.js"></script><script src="dashboards.js"></script>
<script>
const view=gentDashboards;
const rows=["A","B","C"].map((agent,i)=>({agent,chat:"Chat "+agent,collapsed:i===0,revision:1,
    board:{title:"Board "+agent, html:"<p>Document "+agent+"</p>",widgets:[]}}));
const draw=()=>view.receive({rows});
const card=id=>document.querySelector('.board-card[data-agent="'+id+'"]');
const panel=()=>document.querySelector('.board-order-panel');
const bay=()=>document.querySelector('.board-bay');
const clip=document.getElementById("clip");
function rect(node){const r=node.getBoundingClientRect();return [r.left,r.top,r.width,r.height]}
function point(node){const [x,y,w,h]=rect(node);return [Math.round(x+w/2),Math.round(y+h/2)]}
function start(single){view.mount(document.getElementById("dashboard-content"),{single});
    if(single) rows.splice(1); draw();}
</script>"""


def wait(probe, description):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        while Gtk.events_pending():
            Gtk.main_iteration_do(False)
        result = probe()
        if result:
            return result
        time.sleep(.015)
    raise AssertionError(description)


class Fixture:
    def __init__(self):
        self.window = Gtk.Window(title="Gent card fixture")
        self.window.set_default_size(440, 500)
        self.web = WebKit2.WebView.new_with_context(WebKit2.WebContext.new_ephemeral())
        self.window.add(self.web)
        self.window.show_all()
        self.web.grab_focus()

    def load(self, single=False):
        self.web.load_html(PAGE, UI.as_uri() + "/")
        wait(lambda: not self.web.is_loading(), "local renderer loaded")
        self.js(f"start({json.dumps(single)})")

    def js(self, script):
        result = []

        def received(web, task):
            try:
                value = web.evaluate_javascript_finish(task)
                result.append((True, json.loads(value.to_string())))
            except (GLib.Error, ValueError) as error:
                result.append((False, str(error)))

        self.web.evaluate_javascript("JSON.stringify((()=>{" + script + ";return null})())",
                                     -1, None, None, None, received)
        wait(lambda: result, "WebKit evaluation returned")
        ok, value = result[0]
        assert ok, value
        return value

    def mouse(self, selector):
        x, y = self.js("return point(" + selector + ")")
        self.mouse_at(x, y)

    def mouse_at(self, x, y):
        _, ox, oy = self.web.get_window().get_origin()
        self.input("mousemove", str(round(x+ox)), str(round(y+oy)))

    @staticmethod
    def input(*args):
        subprocess.run(["xdotool", *args], check=True, timeout=5)

    def drag(self, selector='card("B").querySelector(".board-toggle")'):
        self.mouse(selector)
        self.input("mousedown", "1", "mousemove_relative", "--", "9", "0")
        wait(lambda: self.js("return !!panel()"), "drag crossed the threshold")

    def click_toolbar(self):
        before = self.js("return fullscreenClicks")
        self.mouse('document.getElementById("dashboard-fullscreen")')
        self.input("click", "1")
        wait(lambda: self.js("return fullscreenClicks") == before + 1,
             "the first physical toolbar click activated Fullscreen once")


def fullscreen_reorder(f):
    f.load()
    f.window.resize(1200, 500)
    wait(lambda: f.js("return innerWidth===1200"), "WebKit viewport fits four gallery columns")
    f.js("""
        document.body.classList.add("dashboard-fullscreen");
        for (let i=3; i<32; i++) rows.push({agent:"extra"+i, chat:"Chat "+i, collapsed:true,
            revision:1, board:{title:"Board "+i, html:"<p>Extra</p>", widgets:[]}});
        rows[0].grid_span=2;
        view.receive({rows, grid_columns:3, grid_rows:1});
        card("B").querySelector(".board-toggle").scrollIntoView({block:"center"});
    """)
    assert f.js('return !card("B").hidden && card("C").hidden && rect(card("A"))[2]>1.9*rect(card("B"))[2]')
    wait(lambda: f.js('return !!card("B").querySelector("iframe")'), "spanning gallery is ready")
    # The select and its options keep their native pointer handling.
    assert f.js("""
        const select=card("B").querySelector(".board-grid-span");
        return [select, select.options[0]].every(node=>node.dispatchEvent(new PointerEvent(
            "pointerdown",{bubbles:true,cancelable:true,isPrimary:true,button:0,pointerId:901})))
    """)
    documents = f.js("return [issued,released]")
    global_order = f.js("return rows.map(r=>r.agent)")

    def selected():
        return f.js("return [...panel().children].findIndex(s=>s.hasAttribute('data-dragged'))")

    f.drag()
    boxes = f.js("return [...panel().children].map(rect)")
    assert len(boxes) == len(global_order)
    x, y, w, h = boxes[0]
    assert 38 <= h <= 48
    for i, (left, top, width, height) in enumerate(boxes):
        assert abs(left-boxes[i % 3][0]) < 1 and abs(top-boxes[i//3*3][1]) < 1
        assert abs(width-w) < 1 and height == h
    assert boxes[2][0] > boxes[1][0] > x and boxes[3][1] > y+h
    # Move in both gutter directions, across the hidden page boundary.
    for index, px, py in [(2, boxes[2][0]-1, y+h/2), (4, boxes[1][0]+w/2, boxes[3][1]-1)]:
        f.mouse_at(px, py)
        wait(lambda: selected() == index, "2D gallery gutter picked the adjacent slot")
        expected = global_order.copy()
        expected.insert(index, expected.pop(1))
        assert f.js("return [...panel().children].map(s=>s.dataset.agent)") == expected
        assert f.js("""return [...panel().children].every(s=>
            s.querySelector("strong").textContent===card(s.dataset.agent).querySelector("h2").textContent &&
            s.querySelector(".board-publisher").textContent===card(s.dataset.agent).querySelector(".board-publisher").textContent)
            && getComputedStyle(panel().querySelector("[data-dragged]")).outlineStyle==="dashed" """)
        assert f.js("return [...panel().children].map(rect)") == boxes
    assert f.js("return [issued,released,calls]") == [*documents, []]
    f.input("mouseup", "1")
    wait(lambda: f.js("return calls.length"), "cross-page drop sent")
    assert f.js("return calls.splice(0)") == [{"op":"dashboard_move","agent":"B","before":"extra5"}]

    # Direct move shortcuts and the picker both use the visible grid's stride.
    handle = 'card("B").querySelector(".board-move")'
    f.js(handle+'.focus()')
    f.input("key", "Down")
    wait(lambda: f.js("return calls.length"), "direct two-dimensional keyboard move")
    assert f.js("return calls.splice(0)") == [{"op":"dashboard_move","agent":"B","before":"extra5"}]
    f.input("key", "space")
    wait(lambda: f.js("return !!panel()"), "keyboard opened the grid")
    for key, index in [("Down",4), ("Right",5), ("Right",5), ("Up",2), ("End",31), ("Left",30), ("Up",27)]:
        f.input("key", key)
        wait(lambda: selected() == index, "grid selection after "+key)
    f.input("key", "Home")
    wait(lambda: selected() == 0, "Home reached the first global slot")
    f.js('view.receive({rows, grid_columns:4, grid_rows:1})')
    wait(lambda: f.js("return rect(panel().children[3])[1]===rect(panel().children[0])[1]"),
         "open picker follows updated gallery tracks")
    f.input("key", "Down")
    wait(lambda: selected() == 4, "Down follows the new four-column geometry")
    f.input("key", "Escape")
    wait(lambda: f.js("return !panel() && !calls.length"), "cancelled the fullscreen picker")

    f.js('view.receive({rows, grid_columns:3, grid_rows:1})')
    f.drag()
    px, py, pw, ph = f.js("return rect(panel())")
    f.mouse_at(px+pw*.83, py+ph-2)
    wait(lambda: f.js("return panel().scrollTop>0 && panel().scrollTop+panel().clientHeight>=panel().scrollHeight-1"),
         "pointer scrolled through off-page grid rows")
    assert selected() == 31, "empty trailing cell maps to final global destination"
    f.input("mouseup", "1")
    wait(lambda: f.js("return calls.length"), "dropped at final global position")
    assert f.js("return calls.splice(0)") == [{"op":"dashboard_move","agent":"B","before":None}]
    assert f.js("return [issued,released]") == documents


def main():
    f = Fixture()
    try:
        f.load()
        wait(lambda: f.js('return document.querySelectorAll("iframe").length===2'), "initial frames")
        assert f.js('return card("A").querySelector(".board-toggle").getAttribute("aria-expanded")') == "false"
        # The subsequent drag test scrolls the first title to within a few
        # pixels of the fixed toolbar. Test right-click before that scroll.
        # Wait for WebKit itself to see the pointer over the intended target.
        f.window.present()
        f.web.grab_focus()
        f.js("""window.addEventListener("contextmenu", e => {
            window.lastContext = [e.target.id || e.target.className, e.defaultPrevented, e.isTrusted];
        })""")

        def right_click(selector, name):
            f.js("window.lastContext = null")
            wait(lambda: f.js(f"""const node = {selector};
                return document.hasFocus() && document.elementFromPoint(...point(node)) === node"""),
                 "visible right-click target " + name)
            f.mouse(selector)
            wait(lambda: f.js(f"return {selector}.matches(':hover')"), "pointer over " + name)
            f.input("click", "3")
            observed = wait(lambda: f.js("return window.lastContext"), "physical right-click on " + name)
            assert observed == [name, True, True], (name, observed)

        right_click('card("A").querySelector(".board-toggle")', "board-toggle")
        labels = f.js("return [...document.querySelectorAll('[role=menuitem]')].map(n => n.textContent)")
        assert "Open dashboard in new window" in labels and "Expand dashboard" in labels, labels
        assert "Hide dashboard" not in labels and f.js("return !calls.length && !panel()")
        f.input("key", "Return")
        wait(lambda: f.js("return opened.length"), "dashboard action from context menu")
        assert f.js("return opened.splice(0)") == [["A", False]]
        right_click('document.getElementById("dashboard-fullscreen")', "dashboard-fullscreen")
        assert f.js("return !document.querySelector('[role=menu]') && !fullscreenClicks && !calls.length")
        f.js("""window.scrolled = false; clip.scrollTop=76;bay().scrollTop=4;
            requestAnimationFrame(() => requestAnimationFrame(() => { window.scrolled = true; }))""")
        wait(lambda: f.js("return window.scrolled"), "painted scrolled drag targets")
        frames = f.js("return issued")
        scroll = f.js("return [clip.scrollTop,bay().scrollTop]")
        # Release the cancelled drag over an opaque document, then physically
        # click a shell control outside the gallery, as in the windowed tray.
        frame = 'card("B").querySelector("iframe")'
        assert f.js('return document.elementFromPoint(...point('+frame+')) === '+frame)
        for control in (".board-move", ".board-toggle", ".board-publisher", ".board-updated"):
            f.mouse(f'card("A").querySelector("{control}")')
            f.input("mousedown", "1", "mousemove_relative", "--", "5", "0")
            assert f.js("return !panel() && getSelection().isCollapsed"), control
            f.input("mousemove_relative", "--", "4", "0")
            wait(lambda: f.js("return !!panel()"), "drag crossed the threshold")
            f.mouse(frame)
            assert f.js("return getSelection().isCollapsed"), control
            if control == ".board-move":
                f.input("key", "Escape")
            else:
                f.js('dispatchEvent(new CustomEvent("gent-message",{detail:{dashboard_reorder_cancel:true}}))')
            wait(lambda: f.js("return !panel()"), "Escape cancelled the held drag")
            f.input("mouseup", "1")
            assert f.js("return getSelection().isCollapsed"), control
            f.click_toolbar()
            assert f.js("return !panel() && !calls.length")
            assert f.js("return tracking.splice(0)") == [True, False]
        f.mouse('card("A").querySelector(".board-toggle")')
        f.input("click", "1")
        wait(lambda: f.js("return calls.length"), "clicking the title still toggles the card")
        assert f.js("return calls.splice(0)") == [{"op":"dashboard_collapse","agent":"A","collapsed":False}]
        f.drag()
        geom = f.js("""return {panel:rect(panel()),clip:rect(clip),bay:rect(bay()),
          slots:[...panel().children].map(n=>rect(n))}""")
        _, y, _, h = geom["panel"]
        assert abs(y-max(geom["clip"][1], geom["bay"][1])) <= 1
        assert abs(y+h-min(geom["clip"][1]+geom["clip"][3], geom["bay"][1]+geom["bay"][3])) <= 1
        heights = [r[3] for r in geom["slots"]]
        assert min(heights) >= 38 and max(heights)-min(heights) < 1
        assert sum(heights) >= h-20
        for i, expected in [(2, "ACB"), (0, "BAC"), (1, "ABC"), (2, "ACB")]:
            f.mouse(f"panel().children[{i}]")
            wait(lambda: f.js("return [...panel().children].map(n=>n.dataset.agent).join('')") == expected,
                 "preview order follows the pointer")
            assert f.js("""const row=panel().querySelector('[data-dragged]');
                return [row.textContent,getComputedStyle(row).outlineStyle,
                        panel().querySelectorAll('[data-dragged]').length]""") == [f"{i+1}Board BChat B", "dashed", 1]
            assert f.js("return [...panel().children].map(n=>n.textContent)") == [
                str(j+1)+"Board "+c+"Chat "+c for j,c in enumerate(expected)]
            assert f.js("return calls.length") == 0
        assert f.js("return [...panel().children].map(n=>rect(n))") == geom["slots"]
        f.input("key", "Escape", "mouseup", "1")
        wait(lambda: f.js("return !panel()"), "Escape dismissed drop zones")
        assert f.js("return [clip.scrollTop,bay().scrollTop]") == scroll
        assert f.js("return [issued,released,calls]") == [frames, [], []]
        assert f.js("return tracking.splice(0)") == [True, False]
        f.drag()
        f.js('dispatchEvent(new CustomEvent("gent-message",{detail:{dashboard_reorder_cancel:true}}))')
        f.input("mouseup", "1")
        assert f.js("return !panel() && !calls.length")
        assert f.js("return tracking.splice(0)") == [True, False]
        # Simulate a platform interruption after capture, then physically release.
        f.drag()
        f.js('card("B").querySelector(".board-toggle").releasePointerCapture(pointer)')
        f.input("mousemove_relative", "--", "2", "0")
        wait(lambda: f.js("return !panel()"), "lost capture removed preview while the button was held")
        f.input("mouseup", "1")
        assert f.js("return [issued,released,calls]") == [frames, [], []]
        assert f.js("return [clip.scrollTop,bay().scrollTop]") == scroll
        f.drag()
        f.mouse("panel().lastElementChild")
        f.input("mouseup", "1")
        wait(lambda: f.js("return calls.length"), "pointer drop request")
        assert f.js("return calls.splice(0)") == [{"op":"dashboard_move","agent":"B","before":None}]
        assert f.js("return getSelection().isCollapsed")
        assert f.js("return [issued,released]") == [frames, []]

        # The supervisor decides the order. Focus follows the same card.
        f.js('rows.push(rows.splice(1,1)[0]);draw()')
        assert f.js('return [...document.querySelectorAll(".board-card")].map(n=>n.dataset.agent)') == ["A","C","B"]
        assert f.js('return document.activeElement===card("B").querySelector(".board-move")')
        assert f.js('return rows.map(r=>card(r.agent).querySelector(".board-toggle").ariaExpanded)') == ["false","true","true"]
        f.click_toolbar()
        assert f.js("return !panel() && !calls.length")
        f.js('card("B").querySelector(".board-move").focus()')
        f.input("key", "Up")
        wait(lambda: f.js("return calls.length"), "keyboard move")
        assert f.js("return calls.splice(0)") == [{"op":"dashboard_move","agent":"B","before":"C"}]

        # A late URL must be released without mounting, even after reopening a newer revision.
        f.js('rows[0].collapsed=false;rows[0].board.html="<p>hold-open</p>";draw()')
        late = f.js("return issued.at(-1)")
        f.js('card("A").querySelector(".board-toggle").focus()')
        f.input("key", "space")
        wait(lambda: f.js("return calls.length"), "Space toggled the heading")
        assert f.js("return calls.splice(0)") == [{"op":"dashboard_collapse","agent":"A","collapsed":True}]
        f.js('rows[0].collapsed=true;draw();view.receive({unchanged:true});rows[0].board.html="<p>Latest</p>";draw()')
        assert f.js("return issued.at(-1)") == late
        f.js('rows[0].collapsed=false;draw();held()')
        wait(lambda: f.js('return !!card("A").querySelector("iframe") && released.includes('+json.dumps(late)+')'),
             "late URL released and current revision visible")
        assert f.js('return card("A").querySelector("iframe").src===issued.at(-1)')
        f.js('rows[0].collapsed=true;draw()')
        assert f.js('return released.includes(issued.at(-1)) && !card("A").querySelector("iframe")')

        for label, fullscreen in [("Open dashboard in new window", False), ("Open dashboard in fullscreen", True)]:
            selector = f'card("A").querySelector("[aria-label=\'{label}\']")'
            f.js(selector+'.scrollIntoView({block:"center"})')
            f.mouse(selector)
            f.input("mousedown", "1", "mousemove_relative", "--", "7", "0", "mouseup", "1")
            wait(lambda: f.js("return opened.length"), "header icon clicked without dragging the card")
            assert f.js("return opened.splice(0)") == [["A", fullscreen]]
            assert f.js("return !panel() && !calls.length")

        # WebKit can send a common-ancestor click when a press starts on an icon
        # but ends over the title. It must not turn into a disclosure click.
        f.mouse('card("A").querySelector(".board-hide")')
        f.input("mousedown", "1")
        f.mouse('card("A").querySelector(".board-toggle")')
        f.input("mouseup", "1")
        assert f.js("return !panel() && !calls.length && !opened.length")

        # Many boards retain readable targets and every position is keyboard reachable.
        f.js('for(let i=0;i<25;i++) rows.push({...rows[0],agent:"more"+i});draw();card("B").querySelector(".board-move").click()')
        assert f.js("return panel().scrollHeight>panel().clientHeight && rect(panel().lastElementChild)[3]>=38")
        f.input("key", "End")
        wait(lambda: f.js("return panel().lastElementChild.hasAttribute('data-dragged') && "
                          "panel().lastElementChild.dataset.agent==='B'"),
             "keyboard preview moves the outlined title to the last slot")
        f.input("key", "Return")
        wait(lambda: f.js("return calls.length"), "last slot activated via keyboard")
        assert f.js("return calls.splice(0)") == [{"op":"dashboard_move","agent":"B","before":None}]
        f.js('card("B").querySelector(".board-toggle").scrollIntoView({block:"center"})')
        f.drag()
        x, y, width, height = f.js("return rect(panel())")
        _, ox, oy = f.web.get_window().get_origin()
        f.input("mousemove", str(round(ox+x+width/2)), str(round(oy+y+height-2)))
        wait(lambda: f.js('return panel().scrollTop > 100'), "drag edge scroll reached later positions")
        f.input("key", "Escape", "mouseup", "1")
        wait(lambda: f.js("return !panel()"), "Escape ended the scrolling drag")
        assert f.js("return !calls.length")

        fullscreen_reorder(f)
        f.load(single=True)
        wait(lambda: f.js('return !!document.querySelector("iframe")'), "collapsed gallery board opened in single view")
        assert f.js('return !document.querySelector(".board-toggle,.board-move,.board-hide,.board-restore")')
        print("PASS WebKit card disclosure, URL lifetime, windowed and fullscreen grid reordering, cross-page moves, isolated header actions and single view")
        exercise_grid(f, UI, wait)
        exercise_suspension(f, UI, wait)
        exercise_unsuspend(f, UI, wait)
        exercise_web_move(f, UI, wait)
    finally:
        f.window.destroy()


if __name__ == "__main__":
    main()
