#!/usr/bin/env python3
"""Exercise host binding transitions over real MCP/RPC without model calls."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import tomllib
import uuid
from mcp_client import Client
from mcp_fixtures import PNG
from relay_checks import assert_reply_hint


def quip_bindings(base, folder, clients, codex, codex_meta):
    session = str(uuid.uuid4())
    sibling = str(uuid.uuid4())
    profile = Path(folder) / 'quip profile'
    profile.mkdir(mode=0o700)

    def command(native_id, scope):
        return ['env', f'QUIP_SESSION_ID={native_id}', f'QUIP_MCP_SCOPE={scope}',
                f'QUIP_HOME={profile}', f'QUIP_CONFIG_HOME={profile}',
                *base, 'mcp', 'serve', '--host', 'quip']

    for scope in ('', 'root'):
        result = subprocess.run(command(session, scope), input='', text=True,
                                capture_output=True, timeout=5)
        assert result.returncode and 'per-chat MCP' in result.stderr

    def connect(native_id, name='quip'):
        client = Client(command(native_id, 'chat'), client_name=name)
        clients.append(client)
        return client

    impostor = connect(session, 'different-host')
    impostor.call('gent_register', {'provider': 'quip'}, error=True)
    impostor.close()
    first = connect(session)
    first.call('gent_register', {'provider': 'codex'}, error=True)
    identity = first.call('gent_register', {'provider': 'quip', 'icon': 'monitor'})[0]['agent']
    assert first.call('gent_update_profile', {'color': 'cyan'})[0]['agent']['icon'] == 'monitor'
    assert identity['name'].startswith('quip-')
    other = connect(sibling)
    other_id = other.call('gent_register', {'provider': 'quip'})[0]['agent']['id']
    assert other_id != identity['id']
    assert first.call('gent_identity', meta={'threadId': sibling})[0]['agent']['id'] == identity['id']
    question = first.call("gent_user_post", {"request_id": first.request_id(), "question": True, "text": "Ship?"})[0]
    assert question["message_id"] in first.call("gent_request_ids")[1]["content"][1]["text"]
    assert "pending" not in other.call("gent_user_context")[0]
    first.call("gent_user_resolve", {"message_id": question["message_id"]})
    assert len(first.call("gent_request_ids")[1]["content"]) == 1
    subprocess.run([*base, "inbox", "chat", identity["id"], "--tag", "general"], check=True, capture_output=True)
    other.call("gent_user_tag_create", {"name": "host-quip"}, error=True)
    assert first.call("gent_user_tag_create", {"name": "host-quip"})[0]["created"]
    subprocess.run([*base, "inbox", "chat", identity["id"], "--clear"], check=True, capture_output=True)
    first.close()
    first = connect(session)
    assert first.call('gent_identity')[0]['agent']['id'] == identity['id']

    message = codex.call('gent_send_non_blocking', {'recipient': identity['id'],
                         'request_id': codex.request_id(meta=codex_meta),
                         'text': 'Quip binding test'}, meta=codex_meta)[0]['message_id']
    assert other.call('gent_inbox', {'message_id': message})[0] == []
    first.call('gent_inbox', {'message_id': 'unknown'}, error=True)
    assert first.call('gent_inbox', {'message_id': str(uuid.uuid4())})[0] == []
    assert [item['id'] for item in first.call('gent_inbox', {'message_id': message})[0]] == [message]
    reply = first.call('gent_reply', {'message_id': message, 'request_id': first.request_id(),
                                      'text': 'Quip reply'})[0]['message_id']
    assert any(item['id'] == reply for item in codex.call('gent_inbox', meta=codex_meta)[0])
    codex.call('gent_ack', {'message_id': reply}, meta=codex_meta)
    print('PASS: chat-scoped Quip MCP identity, reconnect, isolated inbox and Codex reply')


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else 'target/debug/gent').resolve()
    with tempfile.TemporaryDirectory(prefix='gent-bind-', dir='/tmp') as folder:
        home = Path(folder) / "state ' $HOME"
        base = [str(binary), '--home', str(home)]
        clients = []
        daemon = None

        def cli(*args, **kwargs):
            return subprocess.run(base + list(args), text=True, capture_output=True, timeout=15, **kwargs)

        def connect(host):
            directory = Path(folder) / host
            cli('integration', 'install', host, '--config-dir', str(directory), check=True)
            configuration = (tomllib.loads((directory / 'config.toml').read_text()) if host == 'codex'
                             else json.loads((directory / '.claude.json').read_text()))
            spec = configuration['mcp_servers' if host == 'codex' else 'mcpServers']['gent']
            client = Client([spec['command'], *spec['args']], client_name='codex-mcp-client' if host == 'codex' else host)
            clients.append(client)
            return client

        try:
            cli('cluster', 'new', 'bindings-proof', '--local', check=True)
            daemon = subprocess.Popen(base + ['daemon', 'run'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            deadline = time.monotonic() + 10
            while cli('daemon', 'status').returncode:
                assert daemon.poll() is None and time.monotonic() < deadline
                time.sleep(.05)
            codex = connect('codex')
            a, b = {'threadId': str(uuid.uuid4()), 'sessionId': 'same-root'}, {'threadId': 'thread-b', 'sessionId': 'same-root'}
            registered = codex.call('gent_register', {'name': 'a', 'provider': 'codex'}, meta=a)[0]
            meta = codex.rpc("tools/list", {})["result"]["_meta"]
            catalogue = meta["gent.link/catalogue"]
            assert len(catalogue) == 24 and registered["connector_catalogue"] == catalogue
            assert "connector_update" not in registered
            assert "connector_update" not in codex.call("gent_request_ids", meta=a)[0]
            assert cli("integration", "reload-codex", str(uuid.uuid4()), "--config-dir",
                       str(Path(folder) / "codex")).returncode != 0
            assert registered['codex_wake']['state'] == 'socket_unavailable'
            assert registered['codex_wake']['thread_id'] == a['threadId']
            assert codex.call('gent_identity', meta=a)[0]['codex_wake'] == registered['codex_wake']
            aid = registered['agent']['id']
            bid = codex.call('gent_register', {'name': 'b', 'provider': 'codex'}, meta=b)[0]['agent']['id']
            assert aid != bid
            assert codex.call('gent_update_profile', {'icon': 'git-merge'}, meta=a)[0]['agent']['id'] == aid
            assert 'icon' not in codex.call('gent_identity', meta=b)[0]['agent']
            codex.call('gent_identity', {'threadId': a['threadId']}, error=True, meta=b)
            codex.call('gent_identity', error=True, meta={'sessionId': 'same-root'})
            assert codex.call('gent_identity', meta=b)[0]['agent']['id'] == bid
            duplicate = connect('codex')
            duplicate.call('gent_identity', error=True, meta=a)
            duplicate.close()
            codex.close()
            polling = Client(base + ['mcp', 'serve', '--host', 'codex'], client_name='codex-mcp-client')
            clients.append(polling)
            manual = polling.call('gent_identity', meta=a)[0]
            assert manual['agent']['id'] == aid and manual['codex_wake']['state'] == 'socket_not_configured'
            assert polling.call('gent_inbox', meta=a)[0] == []
            polling.close()
            codex = connect('codex')
            assert codex.call('gent_identity', meta=a)[0]['agent']['id'] == aid

            claude = connect('claude-code')
            settings = json.loads((Path(folder) / 'claude-code/settings.json').read_text())
            hook = settings['hooks']['PreToolUse'][0]['hooks'][0]['command']

            def call(session, tool, arguments=None, agent=None, *, raw=False):
                arguments = arguments or {}
                use = 'toolu_' + uuid.uuid4().hex
                event = {'session_id': session, 'tool_use_id': use, 'tool_name': 'mcp__gent__' + tool,
                         'tool_input': arguments, 'hook_event_name': 'PreToolUse'}
                if agent:
                    event['agent_id'] = agent
                subprocess.run(['/bin/sh', '-c', hook], input=json.dumps(event), text=True, capture_output=True, check=True, timeout=15)
                result = claude.call(tool, arguments, meta={'claudecode/toolUseId': use})
                return result if raw else result[0]

            claude.call('gent_identity', error=True, meta={'claudecode/toolUseId': 'no-hook'})
            old = call('chat-old', 'gent_register', {'name': 'old', 'provider': 'claude-code'})['agent']['id']
            assert 'codex_wake' not in call('chat-old', 'gent_identity')
            new = call('chat-new', 'gent_register', {'name': 'new', 'provider': 'claude-code'})['agent']['id']
            child = call('chat-old', 'gent_register', {'name': 'child', 'provider': 'claude-code'}, agent='child')['agent']['id']
            assert len({aid, bid, old, new, child}) == 5
            assert call('chat-old', 'gent_update_profile', {'icon': 'satellite'}, agent='child')['agent']['id'] == child
            assert 'icon' not in call('chat-old', 'gent_identity')['agent']

            def context(host, session, event, agent=None):
                path = Path(folder) / host / ("hooks.json" if host == "codex" else "settings.json")
                entries = json.loads(path.read_text())["hooks"][event]
                commands = [h["command"] for e in entries for h in e["hooks"] if "gent-inbox-context-v1" in h["command"]]
                assert len(commands) == 1
                result = subprocess.run(["/bin/sh", "-c", commands[0]],
                    input=json.dumps(dict(hook_event_name=event, session_id=session, agent_id=agent,
                                          prompt="PRIVATE", tool_response="PRIVATE")),
                    text=True, capture_output=True, check=True, timeout=5)
                assert "PRIVATE" not in result.stdout
                return json.loads(result.stdout).get("hookSpecificOutput", {}).get("additionalContext", "")

            for host, identity, other, invoke in [
                ("codex", a["threadId"], b["threadId"], lambda op, args: codex.call(op, args, meta=a)[0]),
                ("claude-code", "chat-old", "chat-new", lambda op, args: call("chat-old", op, args))
            ]:
                assert not context(host, identity, "UserPromptSubmit")
                # Simulate an attached pre-catalogue stdio process. A host
                # hook may only advise the corresponding registered chat.
                key = hashlib.sha256(json.dumps(["gent-host-binding-v1", identity, None],
                                                 separators=(",", ":")).encode()).hexdigest()
                marker, = (home / "host-bindings").glob("*/" + key + ".key.tools")
                assert marker.read_text() == catalogue
                marker.unlink()
                notice = context(host, identity, "UserPromptSubmit")
                assert catalogue in notice and "gent_identity" in notice
                if host == "codex":
                    assert "gent integration reload-codex " + identity in notice
                else:
                    assert "/mcp" in notice
                assert not context(host, identity, "PostToolUse")
                assert not context(host, other, "UserPromptSubmit")
                marker.write_text(catalogue)
                marker.chmod(0o600)
                questions = [invoke("gent_user_post", dict(question=True, text=title,
                    request_id=invoke("gent_request_ids", {})["request_ids"][0]))["message_id"] for title in ["Window?", "Reviewer?"]]
                for event in ["UserPromptSubmit", "PostToolUse"]:
                    step = context(host, identity, event)
                    assert all(mid in step for mid in questions), (host, event, step)
                    assert not context(host, other, event)
                    if host == "claude-code":
                        assert not context(host, identity, event, "child")
                invoke("gent_user_resolve", {"message_id":questions[0]})
                partial = context(host, identity, "PostToolUse")
                assert questions[1] in partial and questions[0] not in partial
                invoke("gent_user_resolve", {"message_id":questions[1], "withdraw":True})
                assert not context(host, identity, "PostToolUse")
                subprocess.run([*base,"inbox","catch-all","on"], check=True, capture_output=True)
                assert "catch-all is on" in context(host, identity, "PostToolUse")
                subprocess.run([*base,"inbox","catch-all","off"], check=True, capture_output=True)
                assert not context(host, identity, "PostToolUse")
                chat = aid if host == "codex" else old
                cli("inbox", "chat", chat, "--tag", "general", check=True)
                name = "host-" + host
                assert invoke("gent_user_tag_create", {"name": name}) == {"name": name, "created": True}
                assert name in invoke("gent_user_context", {})["available_tags"]
                cli("inbox", "chat", chat, "--clear", check=True)
            print("PASS: per-chat Inbox reminders at prompt and post-tool boundaries")
            names = {t['name'] for t in codex.rpc('tools/list', {})['result']['tools']}
            assert {'gent_wake_schedule', 'gent_wake_schedules', 'gent_wake_unschedule'} <= names
            job = {'name': 'dashboard-refresh', 'prompt': 'Refresh this test dashboard.'}
            receipt = codex.call('gent_wake_schedule', job, meta=a)[0]
            rows = json.loads(cli('--json', 'chats', check=True).stdout)
            assert {row['id'] for row in rows} == {aid, bid, old, new, child}
            all_rows = json.loads(cli('--json', 'agents', '--include-services', check=True).stdout)
            scheduler, = [r for r in all_rows if r['provider'] == 'scheduler']
            assert scheduler['name'] == 'Gent Scheduler'
            before = {r['id']: r.get('gent_volume', {}).get('total', 0) for r in rows if r['id'] in (aid, old)}
            assert {r['chat_id'] for r in codex.call('gent_chats', meta=a)[0]} == {aid, bid, old, new, child}
            assert {r['id'] for r in call('chat-old', 'gent_agents')} == {aid, bid, old, new, child}
            assert receipt['schedule'] == {'kind': 'interval', 'seconds': 1800}
            assert receipt['action'] == {'kind': 'wake_chat'} and receipt['last_run'] is None
            assert isinstance(receipt['next_run_at'], int) and receipt['last_message_id'] is None
            assert codex.call('gent_wake_schedule', dict(job, schedule=receipt['schedule']), meta=a)[0] == receipt
            assert codex.call('gent_wake_schedules', meta=a)[0] == {'jobs': [receipt]}
            assert codex.call('gent_wake_schedules', meta=b)[0] == {'jobs': []}
            assert call('chat-old', 'gent_wake_schedules') == {'jobs': []}
            reboot = dict(job, schedule={'kind': 'cron', 'expression': '@reboot'}, action={'kind': 'new_chat'})
            fresh = call('chat-old', 'gent_wake_schedule', reboot)
            assert fresh['next_run_at'] is None and fresh['last_run'] is None
            assert fresh['action'] == {'kind': 'new_chat', 'context': ''}
            reboot['action']['context'] = 'Use the synthetic training report.'
            updated = call('chat-old', 'gent_wake_schedule', reboot)
            assert updated['action'] == reboot['action']
            assert call('chat-old', 'gent_wake_schedules')['jobs'] == [updated]
            assert call('chat-old', 'gent_wake_unschedule', {'name': job['name']})['removed']
            codex.call('gent_wake_schedule', dict(job, schedule={'kind': 'cron', 'expression': '@reboot',
                       'timezone': 'Unknown/Zone'}), error=True, meta=a)
            for action in [{'kind': 'new_chat', 'path': '/tmp'}, {'kind': 'new_chat', 'context': 'é' * 8193}]:
                codex.call('gent_wake_schedule', dict(job, action=action), error=True, meta=a)
            assert codex.call('gent_wake_schedules', meta=a)[0] == {'jobs': [receipt]}
            for removed in (True, False):
                assert codex.call('gent_wake_unschedule', {'name': job['name']}, meta=a)[0] == {
                    'name': job['name'], 'removed': removed}
            print('PASS: native Codex and Claude wake tools, per-chat scope, defaults, exact retry and removal')
            cli('permission', 'allow', aid, old, '--permission', 'enumerate', 'send', check=True)
            cli('permission', 'allow', old, aid, '--permission', 'enumerate', 'receive', check=True)
            sent = codex.call('gent_send_non_blocking', {'recipient': old, 'request_id': codex.request_id(meta=a), 'text': 'old chat only',
                                          'files': [{'name': 'image.png', 'media_type': 'image/png', 'data_base64': PNG}]}, meta=a)[0]
            assert call('chat-new', 'gent_inbox') == []
            assert call('chat-old', 'gent_inbox', agent='child') == []
            inbox, raw = call('chat-old', 'gent_inbox', raw=True)
            assert inbox[0]['id'] == sent['message_id'] and inbox[0]['files'][0]['data_base64'] == PNG
            assert_reply_hint(raw, f"To reply, call gent_reply with message_id {sent['message_id']}.", optional=True)
            reply = call('chat-old', 'gent_reply', {'message_id': sent['message_id'],
                         'request_id': call('chat-old', 'gent_request_ids')['request_ids'][0],
                         'text': 'Native receipt fixture'})
            inbox, raw = codex.call('gent_inbox', meta=a)
            assert inbox[0]['id'] == reply['message_id']
            assert_reply_hint(raw, f"To reply, call gent_reply with message_id {reply['message_id']}.", optional=True)
            rows = json.loads(cli('--json', 'chats', check=True).stdout)
            after = {r['id']: r['gent_volume']['total'] for r in rows if r['id'] in before}
            assert after == {chat: count + 2 for chat, count in before.items()}

            def codex_call(name, args):
                return codex.call(name, args, meta=a)

            def claude_call(name, args):
                return call('chat-old', name, args, raw=True)

            def fresh(client):
                return client('gent_request_ids', {})[0]['request_ids'][0]

            for sender, receiver, target in ((codex_call, claude_call, old), (claude_call, codex_call, aid)):
                attachment = sender('gent_relay_attach', {'target': target, 'request_id': fresh(sender)})[0]['attachment']['id']
                for tool in ('gent_send', 'gent_relay_send'):
                    isolated = tool == 'gent_send'
                    address = {'recipient': target} if isolated else {'attachment_id': attachment}
                    args = dict(address, request_id=fresh(sender), text='Synthetic request')
                    answer = '  Fixture complete\nsecond line  \n'
                    with ThreadPoolExecutor(max_workers=1) as worker:
                        sending = worker.submit(sender, tool, args)
                        deadline = time.monotonic() + 8
                        while True:
                            head, raw = receiver('gent_relay_next', {})
                            if head:
                                break
                            assert time.monotonic() < deadline, 'request missing from relay_next'
                            time.sleep(.05)
                        turn = head['request']['id']
                        action = (f'Call gent_reply with message_id {turn}.' if isolated else
                                  f'Call gent_relay_respond with turn_id {turn} and outcome complete.')
                        assert_reply_hint(raw, action)
                        inbox, raw = receiver('gent_inbox', {})
                        assert any(m['id'] == turn and m['text'] == args['text'] for m in inbox)
                        assert_reply_hint(raw, action)
                        assert not sending.done(), 'blocking tool returned before the receiver answered'
                        reply_args = {'request_id': fresh(receiver), 'text': answer}
                        if isolated:
                            receiver('gent_reply', dict(reply_args, message_id=turn))
                        else:
                            receiver('gent_relay_respond', dict(reply_args, turn_id=turn, outcome='complete'))
                        status = sending.result()[0]
                        assert status['state'] == 'completed'
                        assert [m['text'] for m in status['responses']] == [answer]
            claude.close()
            claude = connect('claude-code')
            assert call('chat-old', 'gent_identity')['agent']['id'] == old
            assert call('chat-old', 'gent_inbox')[0]['id'] == sent['message_id']
            cli('agent', 'revoke', old, check=True)
            use = 'toolu_' + uuid.uuid4().hex
            cli('integration', 'hook', 'claude-code', input=json.dumps({'session_id': 'chat-old', 'tool_use_id': use,
                'tool_name': 'mcp__gent__gent_register', 'tool_input': {'name': 'retry', 'provider': 'claude-code'}, 'hook_event_name': 'PreToolUse'}), check=True)
            claude.call('gent_register', {'name': 'retry', 'provider': 'claude-code'}, error=True, meta={'claudecode/toolUseId': use})
            print('PASS: per-call chat/subagent isolation, missing metadata/hook rejection, duplicate connection lock, reconnect, image visibility, and revocation')
            for host in ('codex', 'claude-code'):
                cli('integration', 'uninstall', host, '--config-dir', str(Path(folder) / host), check=True)
            assert (home / 'host-bindings').is_dir()
            print('PASS: installed MCP configuration and hook, idempotent installation, and removal retaining bindings')
            quip_bindings(base, folder, clients, codex, a)
        finally:
            for client in clients:
                client.close()
            if daemon and daemon.poll() is None:
                daemon.terminate()
                daemon.wait(timeout=10)


if __name__ == '__main__':
    main()
