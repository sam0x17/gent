"""Native stdio MCP and filesystem checks for a disposable two-node QUIC fixture."""
import base64
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import threading
import time

MIB = 1 << 20
SIZE = 384 * MIB + 17
SHA256 = '7cd1f86769178aa043b478a407c367301c6a76a466683a89dce9209415eb40d6'
MIME = 'application/vnd.gent.direct-file-offer+json'


def wait(probe, description, timeout=120):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(.1)
    raise AssertionError('timed out waiting for ' + description)


def source_file(path):
    digest = hashlib.sha256()
    with path.open('xb') as out:
        for offset in range(0, SIZE, MIB):
            data = hashlib.shake_256(b'gent/native-direct-file/proof-v1\0' +
                                     offset.to_bytes(8, 'big')).digest(min(MIB, SIZE-offset))
            digest.update(data)
            out.write(data)
    assert path.stat().st_size == SIZE and digest.hexdigest() == SHA256


def inspect_file(path):
    digest, count = hashlib.sha256(), 0
    with path.open('rb') as src:
        while data := src.read(MIB):
            digest.update(data)
            count += len(data)
    return count, digest.hexdigest()


def handoff(client, node, kind):
    path = Path(client.call('gent_file_paths')[0][kind + '_directory']).resolve()
    assert path.is_relative_to(node.home.resolve()), 'handoff outside disposable node'
    return path


class Storage:
    """Sample SQLite/WAL/SHM file lengths and count every ordinary file insert."""
    def __init__(self, nodes, relay):
        self.nodes, self.relay = nodes, relay
        self.peaks = {}
        self.stopped = threading.Event()
        self.error = None

    def sample(self):
        def sizes(files):
            total = 0
            for path in files:
                try:
                    total += path.stat().st_size
                except FileNotFoundError:
                    pass  # SQLite can checkpoint and remove a WAL during a sample.
            return total
        groups = {n.home.name: n.home.glob('state.sqlite3*') for n in self.nodes}
        for node in self.nodes:
            groups[node.home.name + '_handoff'] = (p for p in (node.home / 'files').rglob('*') if p.is_file())
        groups['relay'] = (p for p in self.relay.rglob('*') if p.is_file())
        groups['relay_r2_blobs'] = (p for p in self.relay.glob('v3/r2/**/blobs/**/*') if p.is_file())
        for name, files in groups.items():
            self.peaks[name] = max(self.peaks.get(name, 0), sizes(files))

    def __enter__(self):
        for node in self.nodes:
            with closing(sqlite3.connect(node.home / 'state.sqlite3', timeout=10)) as db:
                db.execute('CREATE TABLE proof_attachment_writes(inserts INTEGER, peak_reserved INTEGER, peak_chunks INTEGER)')
                db.execute('INSERT INTO proof_attachment_writes VALUES(0, 0, 0)')
                for table in ['file_chunks', 'file_objects', 'agent_files']:
                    assert db.execute(f'SELECT count(*) FROM {table}').fetchone() == (0,)
                    db.execute(f'''CREATE TRIGGER proof_insert_{table} AFTER INSERT ON {table}
                        BEGIN UPDATE proof_attachment_writes SET inserts=inserts+1,
                          peak_reserved=max(peak_reserved,(SELECT coalesce(sum(reserved_bytes),0) FROM file_objects)),
                          peak_chunks=max(peak_chunks,(SELECT coalesce(sum(length(ciphertext)),0) FROM file_chunks));
                        END''')
                db.commit()
        self.sample()
        self.baseline = dict(self.peaks)

        def run():
            try:
                while not self.stopped.wait(.1):
                    self.sample()
            except Exception as error:
                self.error = error
        self.thread = threading.Thread(target=run)
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stopped.set()
        self.thread.join()

    def result(self):
        self.sample()
        if self.error:
            raise self.error
        ordinary = {}
        for node in self.nodes:
            with closing(sqlite3.connect((node.home / 'state.sqlite3').as_uri() + '?mode=ro', uri=True)) as db:
                counts = db.execute('SELECT * FROM proof_attachment_writes').fetchone()
                assert counts == (0, 0, 0), counts
                ordinary[node.home.name] = dict(zip(('inserts','peak_reserved_bytes','peak_chunk_bytes'),counts))
        assert self.peaks['relay_r2_blobs'] == 0
        return dict(sample_period_ms=100, baseline_bytes=self.baseline,
                    sampled_peak_bytes=self.peaks, ordinary_file_stores=ordinary)


def status(client, msg):
    return client.call('gent_file_transfer_status', {'message_id': msg})[0]


def accept(client, msg):
    return client.call('gent_file_accept', {'message_id': msg})[0]


def cancel(client, msg):
    return client.call('gent_file_transfer_cancel', {'message_id': msg})[0]


def owner_job(node, msg, size):
    summary = node.cli('files', 'status')['direct_transfers']
    assert summary['active_count'] >= 1
    row, = (r for r in summary['active'] if r['message_id'] == msg)
    assert row['size_bytes'] == size and row['direction'] == 'receive', row
    return row


def stats(node):
    def find(value):
        if isinstance(value, dict):
            if 'direct_traffic' in value:
                return value['direct_traffic']
            return next((found for v in value.values() if (found := find(v)) is not None), None)
        return None
    traffic = find(node.cli('sync'))
    assert traffic is not None
    return traffic


def remote_endpoint(node):
    with closing(sqlite3.connect((node.home / 'state.sqlite3').as_uri() + '?mode=ro', uri=True)) as db:
        (endpoint, advert), = db.execute('SELECT endpoint,address FROM direct_peers')
        addresses = json.loads(advert)['endpoint']['addrs']
        assert addresses and all(addr.get('Ip', '').startswith('127.0.0.1:') for addr in addresses)
    return endpoint


def exercise(a, b, sender, reader, stranger, aid, bid, other_id, relay_storage, relay_observed):
    source = handoff(sender, a, 'import') / 'synthetic.bin'
    export = handoff(reader, b, 'export')
    source_file(source)
    small = source.with_name('small.bin')
    small.write_bytes(b'disposable conflict/cancel fixture\n' * 4096)

    def offer(path, recipient=bid, receiver=reader, out=export):
        args = dict(request_id=sender.request_id(), recipient=recipient, name=path.name,
                    media_type='application/octet-stream')
        offered = sender.call('gent_file_offer', args)[0]
        msg = offered['message_id']
        assert sender.call('gent_file_offer', args)[0]['message_id'] == msg
        item = wait(lambda: next((m for m in receiver.call('gent_inbox')[0] if m['id'] == msg), None),
                    'encrypted offer metadata')
        assert not item.get('attachments')
        part, = item['files']
        assert part['media_type'] == MIME
        raw = base64.b64decode(part['data_base64'], validate=True)
        assert len(raw) < 4096
        assert json.loads(raw) == dict(version=1, name=path.name, media_type='application/octet-stream',
                                       bytes=path.stat().st_size)
        for client in [sender, receiver]:
            snapshot = status(client, msg)
            assert snapshot['size_bytes'] == path.stat().st_size and snapshot['transferred_bytes'] == 0
        assert not (out / msg).exists()
        return msg

    def policy_revision(node, allowed):
        explanation = node.cli('permission', 'explain', aid, bid)
        assert (explanation['actor'], explanation['peer']) == (aid, bid)
        assert explanation['authority']['fresh']
        if explanation['policy']['send_unsolicited']['allowed'] != allowed:
            return None
        if not allowed:
            traced, = (t for t in explanation['traces']['actor_to_peer'] if t['permission'] == 'send')
            assert traced['decision'] == 'explicit_deny' and traced['matching_rules']
        return explanation['authority']['revision']

    with Storage([a, b], relay_storage) as storage:
        msg = offer(source)
        for tool in ['gent_file_transfer_status', 'gent_file_accept', 'gent_file_transfer_cancel']:
            stranger.call(tool, {'message_id': msg}, error=True)
        assert status(reader, msg)['state'] == 'offered'
        a.stop()
        accepted = accept(reader, msg)
        assert accepted['transferred_bytes'] == 0
        time.sleep(2)
        assert owner_job(b, msg, SIZE)['transferred_bytes'] == 0 and not (export / msg / source.name).exists()
        # Both processes can exchange ordinary messages through the service.
        # The accepted file must keep waiting when the source disables QUIC.
        a.direct(False)
        a.start()
        probe = sender.call('gent_send_non_blocking', dict(recipient=bid, request_id=sender.request_id(),
                            text='ordinary message while direct transport is off'))[0]['message_id']
        wait(lambda: any(m['id'] == probe for m in reader.call('gent_inbox')[0]), 'relay-only messaging')
        time.sleep(3)
        assert owner_job(b, msg, SIZE)['transferred_bytes'] == 0
        assert relay_observed()['file_object_reservations'] == 0
        a.stop()
        a.direct(True)
        started = time.monotonic()
        a.start()

        def progressed():
            row = status(reader, msg)
            assert row['state'] not in ('complete', 'cancelled', 'expired', 'failed'), row
            return row if 0 < row['transferred_bytes'] < SIZE else None
        wait(progressed, 'nonzero recipient checkpoint', timeout=240)
        # Stop the source first. The recipient can still answer normal MCP/CLI
        # queries and finish committing any range it had already received.
        a.stop(crash=True)
        old_endpoint = remote_endpoint(b)
        checkpoint = owner_job(b, msg, SIZE)['transferred_bytes']
        received_before = stats(b)['received_direct_file_bytes']
        assert 0 < checkpoint < SIZE and received_before >= checkpoint
        b.stop(crash=True)
        b.start()
        persisted = owner_job(b, msg, SIZE)['transferred_bytes']
        assert checkpoint <= persisted < SIZE
        assert status(reader, msg)['transferred_bytes'] == persisted
        a.start()

        # Exercise ordinary messaging after the old QUIC endpoint disappeared
        # and the data worker is resuming. Record the byte cursor at delivery.
        during = sender.call('gent_send_non_blocking', dict(recipient=bid, request_id=sender.request_id(),
                             text='ordinary traffic during direct transfer'))[0]['message_id']
        wait(lambda: any(m['id'] == during for m in reader.call('gent_inbox')[0]), 'ordinary MCP traffic')
        at_delivery = status(reader, msg)['transferred_bytes']

        def completed():
            row = status(reader, msg)
            assert row['state'] not in ('cancelled', 'expired', 'failed'), row
            return row if row['state'] == 'complete' else None
        finished = wait(completed, 'direct transfer completion', timeout=480)
        elapsed = time.monotonic() - started
        assert finished['transferred_bytes'] == finished['size_bytes'] == SIZE
        published = Path(finished['path'])
        assert published.resolve() == export / msg / source.name
        assert inspect_file(published) == (SIZE, SHA256)
        received_after = stats(b)['received_direct_file_bytes']
        sent_after = stats(a)['sent_direct_file_bytes']
        assert received_after == SIZE - persisted, (received_after, persisted)
        assert sent_after >= SIZE - persisted
        assert remote_endpoint(b) != old_endpoint
        wait(lambda: status(sender, msg)['state'] == 'complete', 'source receives final receipt')
        assert status(sender, msg)['transferred_bytes'] == SIZE
        assert b.cli('files', 'status')['direct_transfers']['active_count'] == 0

        cancelled = offer(small)
        revoked = offer(source)
        a.stop()
        accept(reader, cancelled)
        assert cancel(reader, cancelled)['state'] == 'cancelled'
        accept(reader, revoked)
        a.start()
        wait(lambda: 0 < status(reader, revoked)['transferred_bytes'] < SIZE, 'partial transfer before denial')
        b.stop(crash=True)
        with closing(sqlite3.connect((b.home / 'state.sqlite3').as_uri() + '?mode=ro', uri=True)) as db:
            stopped_at = int(db.execute('SELECT transferred_bytes FROM direct_file_transfers WHERE message_id=?',
                                        (revoked,)).fetchone()[0])
        assert 0 < stopped_at < SIZE
        allowed_revision = policy_revision(a, True)
        a.cli('permission', 'deny', aid, bid, '--permission', 'send')
        denied_revision = wait(lambda: policy_revision(a, False), 'sender installs permission denial')
        assert denied_revision > allowed_revision
        b.start()
        wait(lambda: policy_revision(b, False) == denied_revision, 'receiver installs signed permission denial')
        assert status(reader, revoked)['transferred_bytes'] == stopped_at
        other_export = handoff(stranger, b, 'export')
        healthy = offer(small, other_id, stranger, other_export)
        accept(stranger, healthy)
        wait(lambda: status(stranger, healthy)['state'] == 'complete', 'unaffected direct job')
        assert inspect_file(other_export / healthy / small.name) == inspect_file(small)
        assert status(reader, revoked)['transferred_bytes'] == stopped_at
        assert status(reader, cancelled)['state'] == 'cancelled'
        assert status(reader, cancelled)['transferred_bytes'] == 0
        assert not (export / cancelled / small.name).exists()
        assert not (export / revoked / source.name).exists()
        cancel(reader, revoked)
        a.cli('permission', 'inherit', aid, bid, '--permission', 'send')
        wait(lambda: policy_revision(a, True), 'permission restored')
        wait(lambda: policy_revision(b, True), 'receiver restored')

        collision = offer(small)
        protected = export / collision / small.name
        protected.parent.mkdir(mode=0o700)
        protected.write_bytes(b'already owned by the user')
        inode = protected.stat().st_ino
        accept(reader, collision)
        wait(lambda: status(reader, collision)['state'] == 'failed', 'no-clobber conflict')
        assert protected.stat().st_ino == inode and protected.read_bytes() == b'already owned by the user'
    relay = relay_observed()
    assert relay['file_object_reservations'] == relay['peak_object_reserved_bytes'] == relay['r2_blob_bytes'] == 0, relay
    assert relay['mailbox_body_bytes'] < SIZE // 8, relay
    return dict(result='passed', size_bytes=SIZE, sha256=SHA256, checkpoint_bytes=persisted,
                owner_status_message_id=msg, ordinary_message_delivery_at_bytes=at_delivery,
                peer_endpoint_changed=True, deny_revision=denied_revision,
                unchanged_revoked_offset_bytes=stopped_at,
                received_quic_bytes_before_restart=received_before,
                received_quic_bytes_after_restart=received_after, sent_quic_bytes_after_restart=sent_after,
                elapsed_seconds=round(elapsed, 3), mib_per_second_including_restart=round(SIZE / MIB / elapsed, 2),
                relay=relay, storage=storage.result())
