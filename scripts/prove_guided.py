"""Guided installer acceptance checks, invoked by the private setup fixture.

Uses real per-user services and a PTY, isolated homes and shell files. Login is
synthetic; the account fixture does not provide a live ciphertext relay.
"""
import errno
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import subprocess
import time
import tomllib


def prove(binary, root, env, origin, fault, calls):
    installed = set()
    homes = []
    credentials = []
    availability = 'Is this node always connected?'

    def cli(home, *args, code=0):
        result = subprocess.run([str(binary), '--home', str(home), '--json', *args],
            env=env, text=True, capture_output=True, timeout=60)
        assert not any(secret in result.stdout + result.stderr for secret in credentials)
        assert result.returncode == code, (args, result.returncode, result.stderr)
        return json.loads(result.stdout) if result.stdout else None

    def terminal(home, steps, code=0):
        master, slave = pty.openpty()
        process = subprocess.Popen([str(binary), '--home', str(home), 'daemon', 'install',
            '--headless', '--service', origin], stdin=slave, stdout=slave, stderr=slave,
            env=dict(env, SHELL='/bin/zsh'))
        os.close(slave)
        output, index = b'', 0
        declined_linger = False
        until = time.monotonic() + 75
        try:
            while True:
                assert time.monotonic() < until, 'guided terminal timed out'
                readable, _, _ = select.select([master], [], [], .1)
                if readable:
                    try:
                        chunk = os.read(master, 65536)
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                        break
                    if not chunk:
                        break
                    output += chunk
                if not declined_linger and b'Enable startup before login?' in output:
                    os.write(master, b'n\n')
                    declined_linger = True
                if index < len(steps) and steps[index][0].encode() in output:
                    if steps[index][0] == availability:
                        # Enrollment has committed, but a fresh node must not
                        # advertise standby availability until we answer.
                        assert (home / 'config.toml').is_file()
                        assert not cli(home, 'daemon', 'status', code=3)['daemon']['running']
                    os.write(master, steps[index][1])
                    index += 1
                if process.poll() is not None and not readable:
                    break
            assert process.wait(timeout=5) == code, 'guided terminal failed; inspect transcript'
            assert index == len(steps), 'terminal skipped a required prompt'
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            os.close(master)
            (root / (home.name + '-terminal.log')).write_bytes(output)
        return output

    def identity(home, *, migrated=False):
        cfg = tomllib.loads((home / 'config.toml').read_text())
        data = (home / 'identity.key').read_bytes()
        prefix = b'GENTKEY31' if migrated else b'GENTKEY1'
        assert data.startswith(prefix)
        return (cfg['cluster']['id'], cfg['node']['id'],
            hashlib.sha256(data[len(prefix):]).hexdigest())

    try:
        empty = root / 'guided-empty'
        cli(empty, 'daemon', 'install', '--no-input', code=1)
        assert not empty.exists()
        terminal(empty, [('Set up Gent:', b'q\n')], code=1)
        assert not empty.exists()
        terminal(empty, [('Set up Gent:', b'\x04')], code=1)
        assert not empty.exists()
        calls_before = len(calls)
        output = terminal(empty, [('Set up Gent:', b'2\n'),
            ('invitation code, or 43-character secret:', b'gent cluster join invalid\n')], code=1)
        assert b'invalid pairing code' in output
        assert b'Checking GitHub sign-in' not in output and len(calls) == calls_before
        assert not (empty / 'auth/session.json').exists()

        home = root / 'guided-scripted'
        homes.append(home)
        installed.add(home)  # Clean up even if an install partly succeeds.
        fault.update(enroll=True)
        cli(home, 'daemon', 'install', '--new', 'guided-scripted', '--headless',
            '--service', origin, code=1)
        before = identity(home)
        saved = json.loads((home / 'service.json').read_text())
        credentials.extend([saved['credential']['token'],
            json.loads((home / 'auth/session.json').read_text())['token']])
        assert not saved['credential']['confirmed']
        cli(home, 'daemon', 'install', '--new', 'different', '--no-input', code=1)
        cli(home, 'daemon', 'install', '--service', 'https://other.example', '--no-input', code=1)
        rc = root / 'guided.zshrc'
        original = 'export GENT_PROOF_UNRELATED=preserved'  # No final newline.
        rc.write_text(original)
        rc.chmod(0o600)
        args = ('daemon', 'install', '--no-input', '--hooks', '--shell', 'zsh', '--rc-file', str(rc))
        result = cli(home, *args, '--availability', 'always')
        assert result['availability'] == result['effective_availability'] == 'always'
        assert result['daemon']['managed'] and result['enrollment']['status'] == 'configured'
        pid = result['daemon']['pid']
        assert identity(home, migrated=True) == before
        count, contents = len(calls), rc.read_bytes()
        assert cli(home, *args)['daemon']['pid'] == pid
        assert cli(home, 'daemon', 'install', '--new', 'guided-scripted', '--no-input')['daemon']['pid'] == pid
        assert len(calls) == count, 'reinstall unexpectedly contacted the account service'
        assert cli(home, 'node', 'availability')['availability'] == 'always'
        assert rc.read_bytes() == contents and contents.count(b'# >>> gent shell v1:') == 1
        cli(home, 'hooks', 'uninstall', '--shell', 'zsh', '--rc-file', str(rc))
        assert rc.read_text() == original
        cli(home, 'daemon', 'uninstall')
        installed.remove(home)
        assert identity(home, migrated=True) == before

        home = root / 'guided-terminal'
        homes.append(home)
        installed.add(home)
        output = terminal(home, [('Set up Gent:', b'1\n'), ('Cluster name:', b'guided-terminal\n'),
            (availability, b'n\n'),
            ('Set up Gent for Codex CLI?', b'n\n'),
            ('Set up Gent for Codex in VS Code?', b'n\n'),
            ('Set up Gent for Claude Code (CLI and VS Code)?', b'n\n'),
            ('Set up Gent for Quip (chat-scoped MCP)?', b'n\n'),
            ('Install shell PATH and completions?', b'n\n'),
            ('Make all supported chats on this system discoverable by Gent?', b'n\n')])
        status = cli(home, 'daemon', 'status')
        assert status['daemon']['managed'] and status['cluster']['name'] == 'guided-terminal'
        assert cli(home, 'node', 'availability')['availability'] == 'occasional'
        assert output.count(availability.encode()) == 1
        assert output.index(availability.encode()) < output.index(b'Gent daemon is running.')
        assert b'Setup complete.' in output
        cli(home, 'daemon', 'uninstall')
        installed.remove(home)
        report = {'result': 'passed', 'service_backend': status['service']['backend'],
            'checks': ['no-input refusal without state', 'PTY cancellation and EOF',
                'headless login and lost enrollment response', 'bare resume preserves identity',
                'wrong name/service rejection', 'repeat install preserves PID without account access',
                'shell block preservation and removal', 'PTY cluster, availability and shell choices'],
            'provider': 'synthetic GitHub', 'relay_transport': 'not exercised'}
        (root / 'guided-report.json').write_text(json.dumps(report, indent=2) + '\n')
        print('PASS: guided installer, PTY choices/cancellation, interrupted resume, repeated service and shell setup', flush=True)
    finally:
        for home in installed:
            cli(home, 'daemon', 'uninstall')
        for home in homes:
            if (home / 'auth/session.json').exists():
                cli(home, 'auth', 'logout')
