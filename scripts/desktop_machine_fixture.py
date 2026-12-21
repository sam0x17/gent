"""Drive the local machine decision through the real Linux WebKit presenter."""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import uuid

import pyatspi

from desktop_webkit_fixture import click, find, wait_for
from desktop_tray_fixture import TrayHost


def exercise(cli, home, env, created):
    name = created['node']['name']
    path = home / 'network-choice.json'
    path.touch(mode=0o600,exist_ok=False)
    path.write_text(json.dumps(dict(name=name, mode='passive', node=created['node']['id'],
                                    cluster=created['cluster']['id'], prompt=str(uuid.uuid4()),
                                    other=str(uuid.uuid4()), at=0)))
    host = TrayHost(home / 'desktop.sock')
    app = subprocess.Popen([*cli, 'desktop'], env=env)
    try:
        def prompt():
            return find(None, 'active network node for '+name+'?')

        def answer(text):
            wait_for(app, prompt, 'machine choice for '+name, timeout=15)
            subprocess.run(['xdotool','type',text], check=True)
            subprocess.run(['xdotool','key','Return'], check=True)
            wait_for(app, lambda: not prompt(), 'machine response', timeout=6)

        answer('no')
        assert json.loads(path.read_text())['mode'] == 'passive'
        click(app, pyatspi.ROLE_PAGE_TAB, 'Settings')
        answer('no')
        click(app, pyatspi.ROLE_PAGE_TAB, 'Dashboard', exact=True)
        time.sleep(.5)
        assert not prompt()
        menu = host.menu('Daemon passive', lambda check, desc: wait_for(app, check, desc))
        menu('Re-establish this node as primary for '+name)
        answer('yes')
        wait_for(app, lambda: json.loads(path.read_text())['mode'] == 'activating', 'typed activation')
        print('PASS passive Desktop, Settings, dashboard exception and menu reclaim',flush=True)
    finally:
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as control:
                control.sendto(b'quit',str(home / 'desktop.sock'))
            app.wait(timeout=10)
        finally:
            if app.poll() is None:
                app.kill()
                app.wait()
            host.close()
            path.unlink(missing_ok=True)


def exercise_progress(binary, icon, env, home):
    # Send supervisor frames to the real presenter, then inspect the menu
    # a Linux panel receives, including its native visibility/enabled flags.
    from contextlib import closing
    from gi.repository import GLib
    with closing(TrayHost(home / "desktop.sock")) as tray:
        with subprocess.Popen([binary,icon,"tray"],env=env,stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE,text=True) as app:
            try:
                target, item = tray.item()
                menu, = tray.call(target,item,"org.freedesktop.DBus.Properties","Get",
                                  GLib.Variant("(ss)",("org.kde.StatusNotifierItem","Menu")))

                def labels(expected):
                    _, layout = tray.call(target,menu,"com.canonical.dbusmenu","GetLayout",
                                          GLib.Variant("(iias)",(0,1,["label","enabled","visible"])))
                    rows = [p for _,p,_ in layout[2] if p.get("visible",True)
                            and p.get("label","").startswith(("Update","Recovery"))]
                    return [p["label"] for p in rows] == expected and all(
                        p.get("enabled",True) is False for p in rows)

                update = "Update · Building abcdef0 · 1:14"
                recovery = "Recovery · Waiting for relay (2 links) · 3 queued"
                for frame, expected in [
                    ({"update_progress":update},[update]),
                    ({"state":"Running","recovery":recovery},[update,recovery]),
                    ({"update_progress":None},[recovery]),
                    ({"state":"Running","recovery":None},[]),
                ]:
                    print(json.dumps(frame),file=app.stdin,flush=True)
                    wait_for(app,lambda:labels(expected),"disabled progress rows "+str(expected),timeout=6)
            finally:
                app.stdin.close()
                try:
                    app.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    app.kill()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as root:
        home = Path(root) / 'node'
        cli = [Path('bin/gent').resolve(), '--home', home]
        created = json.loads(subprocess.check_output([*cli,'--json','cluster','new','Trial','--local']))
        exercise(cli,home,os.environ,created)
        exercise_progress(Path('bin/gent-desktop').resolve(), home/'desktop-icon.png',os.environ,home)
